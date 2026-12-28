//! Native controls (videos, web views) and the native components the
//! embedding app registers (`nsh/native`'s `nativeComponent`).
//!
//! Each control is an item its node's view hosts ([`NshView::set_native`])
//! filling it: the view keeps decoration, frames, touches and
//! accessibility, as for any view, and [`resized`] keeps the item at the
//! view's bounds.
//!
//! - **Videos** play through Media Foundation's media engine in frame
//!   server mode ([`video`]): decoded on the GPU (the engine shares the
//!   thread's Direct3D device), each new frame is copied into a texture
//!   Direct2D draws in the view, so a video is clipped, transformed and
//!   covered like any other content. `controls` draws a small control bar
//!   (play / pause, a scrubber, the time) over the picture.
//! - **Web views** are WebView2 composition controllers ([`web`]): the page
//!   is a visual of the window's composition ([`crate::compose`]), placed,
//!   clipped and faded like its view by every frame, between what nsh draws
//!   before it and what it draws after it, so nsh content over a page (a
//!   dialog, a sheet, a menu) covers it. The window takes the input and
//!   forwards to the page what nsh's hit testing gives it. In builds without
//!   the `webview` feature, a web view logs a one-time warning and draws a
//!   neutral placeholder (the core handles `onError`, `evaluate`, and web
//!   view requests via `Environment::web_views: false`).
//! - **Registered components**: [`crate::AppView::register_component`]
//!   names a factory; the core creates a [`nsh_core::ViewKind::Native`] container,
//!   names the component ([`MountItem::Component`]) and sends its props as
//!   JSON as they change. A component draws with Direct2D in the view
//!   ([`NativeComponent::draw`]), brings a composition visual of its own
//!   ([`NativeComponent::visual`]: content another device draws, a swap
//!   chain of its own), which the window's composition stacks in order with
//!   nsh's drawing as it stacks a web view's page, placed, clipped and faded
//!   like its view ([`NativeComponent::placed`]), or brings a child
//!   window of its own ([`NativeComponent::window`]), moved where the view
//!   was drawn after every frame ([`Hosted::placed`]), clipped to its
//!   clipping ancestors and its rounded corners with a window region and
//!   hidden while its view is not drawn. Being a window, it sits above
//!   everything nsh draws (the "airspace" limit of child windows): nsh
//!   content drawn over it is covered by it. Components emit events and
//!   report their own size through their [`ComponentContext`].
//!   Registries belong to one `AppView` (and the views made from the same
//!   [`crate::AppOptions`]): no globals.
//!
//! Every control belongs to its surface ([`NativeState`]): stopping the app
//! drops them, so media stops playing and web views close.
//!
//! [`MountItem::Component`]: nsh_core::MountItem::Component

#[cfg(feature = "media")]
mod video;

/// Drops what native components keep on this UI thread between uses, once
/// its last surface closes ([`crate::gfx::release_thread_resources`]).
pub(crate) fn clear_thread_cache() {
    #[cfg(feature = "media")]
    video::clear_thread_cache();
    #[cfg(feature = "webview")]
    web::clear_thread_cache();
    let _ = PLACEHOLDER_FORMAT.try_with(|format| format.borrow_mut().take());
}

#[cfg(test)]
pub(crate) fn is_cached() -> bool {
    PLACEHOLDER_FORMAT.with_borrow(Option::is_some)
}
#[cfg(feature = "webview")]
mod web;
#[cfg(feature = "webview")]
mod web_evaluation;
#[cfg(feature = "webview")]
mod web_input;
#[cfg(feature = "webview")]
mod web_scheme;

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::Arc,
};

use nsh_core::{
    Bounds, Color, Command, Cursor, EventKind, EventPayload, FocusDirection, NativeProps, NodeId,
    PayloadValue, Points, Size, geometry::Point,
};
use nsh_engine::{Access, EngineControl};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value as JsonValue;
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::{
            Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
            DirectComposition::{IDCompositionDesktopDevice, IDCompositionVisual2},
            DirectWrite::{
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_WRAP, IDWriteTextFormat,
            },
            Gdi::{
                CombineRgn, CreateEllipticRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject,
                HRGN, RGN_AND, RGN_DIFF, SetWindowRgn,
            },
        },
        UI::{
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::{
                CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx,
                GWL_STYLE, GetWindowLongPtrW, HWND_TOP, IsChild, SW_HIDE, SWP_NOACTIVATE,
                SWP_NOZORDER, SWP_SHOWWINDOW, SetParent, SetWindowLongPtrW, SetWindowPos,
                ShowWindow, WS_CHILD, WS_CLIPSIBLINGS, WS_POPUP,
            },
        },
    },
    core::{HSTRING, Interface},
};

use crate::{
    compose::Composition,
    gfx,
    image::AssetBase,
    render::{DrawCx, rect_f},
    surface::Surface,
    view::{Hosted, NshView},
};

/// The placement NSH applies to a component's child window. Both rectangles
/// are in physical pixels relative to the parent window's client area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct WindowPlacement {
    /// The full bounds, including any part outside the visible area.
    pub bounds: RECT,
    /// Bounds after rectangular clipping, before rounding the corners.
    pub visible: RECT,
    /// The largest corner radius the host cut the window to (its own
    /// corners or a rounded clipping ancestor's), in physical pixels.
    pub radius: i32,
    /// Physical pixels per point in the parent window.
    pub scale: f32,
}

/// A native component made by a registered factory.
///
/// ```no_run
/// use nsh_platform_windows::{
///     NativeComponent,
///     windows::Win32::Graphics::Direct2D::{Common::D2D1_COLOR_F, ID2D1DeviceContext},
/// };
///
/// /// A filled box whose color the app sets with a `red` prop (0..1).
/// struct Swatch(f32);
///
/// impl NativeComponent for Swatch {
///     fn draw(&self, dc: &ID2D1DeviceContext, size: (f32, f32)) {
///         let color = D2D1_COLOR_F {
///             r: self.0,
///             g: 0.2,
///             b: 0.4,
///             a: 1.0,
///         };
///         // SAFETY: Direct2D calls on the context nsh draws with.
///         unsafe {
///             if let Ok(brush) = dc.CreateSolidColorBrush(&color, None) {
///                 let rect = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
///                     left: 0.0,
///                     top: 0.0,
///                     right: size.0,
///                     bottom: size.1,
///                 };
///                 dc.FillRectangle(&rect, &brush);
///             }
///         }
///     }
///
///     fn set_prop(&mut self, name: &str, value: Option<&serde_json::Value>) {
///         if name == "red" {
///             self.0 = value.and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
///         }
///     }
/// }
/// ```
pub trait NativeComponent {
    /// Draws the component in its view's bounds (`size` points; the context
    /// is in the view's coordinates, clipped to its bounds). Called with
    /// every frame of the window: ask for one with
    /// [`ComponentContext::redraw`] when what it shows changes.
    fn draw(&self, dc: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext, size: (f32, f32)) {
        let _ = (dc, size);
    }

    /// A window of its own (a map, a video surface, a third-party control),
    /// if it has one: nsh makes it a child of the surface's window and
    /// moves, clips and hides it with the view. It sits above whatever nsh
    /// draws, web views included.
    fn window(&self) -> Option<HWND> {
        None
    }

    /// Called after the host changes the placement of [`Self::window`].
    /// `None` means the child is no longer drawn or is fully clipped.
    /// The component can pause a renderer here. NSH still owns the HWND's
    /// size and region. A final callback on destruction is not guaranteed.
    fn window_placed(&mut self, at: Option<WindowPlacement>) {
        let _ = at;
    }

    /// True for a component that brings a composition visual of its own
    /// ([`Self::visual`]). Asked once, when it is made: a frame decides
    /// whether to draw the view or stack a visual before any visual exists,
    /// so a component that only draws is never asked for one and its first
    /// frame is drawn. True with no visual from [`Self::visual`]: its first
    /// frame shows nothing, and it is drawn from the next frame on.
    fn composed(&self) -> bool {
        false
    }

    /// The visual of a [`Self::composed`] component, made on `device`, the
    /// composition device of the window its view is drawn in. The window stacks
    /// it in order with what nsh draws, as it stacks a web view's page: what is
    /// drawn before the view is below it, what is drawn after it above. `None`:
    /// it is drawn with [`Self::draw`] instead.
    ///
    /// When the view moves to another window, `visual` may be called again with
    /// the destination window's composition device so the component can rebind
    /// its visual to that window. Like a web view's page, it is left out of the
    /// window's offscreen drawings (the surface drawn to a picture, shader
    /// effects and transitions).
    fn visual(&mut self, device: &IDCompositionDesktopDevice) -> Option<IDCompositionVisual2> {
        let _ = device;
        None
    }

    /// Where the frame just shown put the view of a composed component
    /// (`None`: it was not drawn — including when its window is hidden or
    /// minimized — and its visual is out of the window's tree): the component
    /// sets its visual to it (its transform, clip, corners and opacity), and
    /// the window commits its composition after. [`crate::Placement::size`],
    /// `clip` and `radii` are in physical pixels already; a component that
    /// needs the window's points-to-pixels scale (for logical drawing metrics
    /// or [`Pointer`] positions) can take it as a prop from
    /// `currentWindow().state()?.scaleFactor ?? pixelRatio()` (in Rust:
    /// `current_window().state()` falling back to `pixel_ratio()`, since
    /// `state()` is `None` in an embedded view), or read
    /// [`crate::element_bounds`] inside a function passed to
    /// `run_on_main_thread` using the element's `ref` node passed in by the
    /// app. A secondary window that closes while the component lives does not
    /// call it with `None`; a main or embedded window destroyed by its host may
    /// call it with `None` once before the component drops with its view.
    fn placed(&mut self, at: Option<crate::Placement>) {
        let _ = at;
    }

    /// Prop `name` changed (`None`: removed). Every prop the app set comes
    /// right after the component is made.
    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>);

    /// JS called `ref.command(name, args)`.
    fn command(&mut self, name: &str, args: &JsonValue) {
        let _ = (name, args);
    }

    /// Prop `name`, bound to an animated value, moved to `value` (on the
    /// frames it changes, without JS). By default, [`Self::set_prop`] with
    /// a JSON number.
    fn set_animated_number(&mut self, name: &str, value: f64) {
        let json = serde_json::Number::from_f64(value).map_or(JsonValue::Null, JsonValue::Number);
        self.set_prop(name, Some(&json));
    }

    /// Prop `name`, bound to an animated color, moved to `argb`
    /// (`0xAARRGGBB`). By default, [`Self::set_prop`] with a JSON number.
    fn set_animated_color(&mut self, name: &str, argb: u32) {
        self.set_prop(name, Some(&JsonValue::from(argb)));
    }

    /// A wheel or touchpad scroll over the component (an image viewer
    /// zooms with it). True when it took it; otherwise the scroll views
    /// around it scroll, as they do by default. Presses, moves and
    /// releases go to its view's handlers unless it takes them
    /// ([`Self::hit`]).
    fn wheel(&mut self, event: &Wheel) -> bool {
        let _ = event;
        false
    }

    /// True when the component takes the pointer at `(x, y)` (points, the
    /// component's coordinates; `size` is its size). Asked for each point,
    /// so a component can take it only where it has something to hit. By
    /// default it takes none: presses, moves and releases go to its view's
    /// handlers (`onPress`, `onMouseMove`).
    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        let _ = (x, y, size);
        false
    }

    /// A pointer event while the component has the pointer: a press went
    /// down where it hits (the moves and the release follow until the
    /// release, also outside its bounds), or the mouse is over where it
    /// hits (moves, then [`PointerKind::Leave`]). Return true on a mouse
    /// down to capture that press, including non-primary buttons. A
    /// declined press follows the normal view handling.
    fn pointer(&mut self, event: &Pointer) -> bool {
        let _ = event;
        false
    }

    /// The cursor over `(x, y)` where it hits; `None` (or
    /// [`Cursor::Auto`]) for its view's.
    fn cursor(&self, x: f32, y: f32) -> Option<Cursor> {
        let _ = (x, y);
        None
    }

    /// NSH's keyboard focus came to the component's view, a Tab stop when
    /// its element is `focusable` (components are not stops by default):
    /// Tab reached it ([`FocusDirection::Forward`]), Shift + Tab
    /// ([`FocusDirection::Backward`]), or `ref.focus()` or a press
    /// ([`FocusDirection::Programmatic`]). A component with a window of its
    /// own ([`Self::window`]) gives the matching control in it the focus
    /// (`SetFocus`), as WinUI's `NavigateFocus` does for an island, and
    /// returns true; keys then go to that window, so the component moves
    /// on with [`ComponentContext::focus_next`] when Tab leaves its last
    /// control. By default it takes none: keys go to its view's handlers.
    fn focus(&mut self, direction: FocusDirection) -> bool {
        let _ = direction;
        false
    }

    /// NSH's keyboard focus left the component's view. If its window still
    /// has the focus, nsh gives it back to the window the view is in after
    /// this returns.
    fn blur(&mut self) {}
}

/// What a pointer did ([`Pointer::kind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PointerKind {
    /// A button (or a finger, a pen) went down.
    Down,
    /// It moved.
    Move,
    /// It went up.
    Up,
    /// The press was taken away (capture lost).
    Cancel,
    /// The mouse left where the component hits.
    Leave,
}

/// A pointer event for a component ([`NativeComponent::pointer`]).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Pointer {
    /// What happened.
    pub kind: PointerKind,
    /// The mouse button that changed on a down or up event. Track the
    /// held buttons until release, clearing them all on cancellation.
    pub button: Option<nsh_core::MouseButton>,
    /// Where (points, the component's coordinates).
    pub x: f32,
    /// Where, vertically.
    pub y: f32,
    /// Consecutive clicks (1, 2 for a double click, ...).
    pub clicks: u32,
    /// Shift held.
    pub shift: bool,
    /// Ctrl held.
    pub ctrl: bool,
    /// Alt held.
    pub alt: bool,
}

impl Pointer {
    fn new(event: &crate::view::ItemPointer) -> Self {
        use crate::input::PointerKind as K;
        Pointer {
            kind: match event.kind {
                K::Down => PointerKind::Down,
                K::Move => PointerKind::Move,
                K::Up => PointerKind::Up,
                K::Cancel => PointerKind::Cancel,
                K::Leave => PointerKind::Leave,
            },
            button: if matches!(event.kind, K::Down | K::Up) && !event.touch && !event.pen {
                crate::input::released_button(event.button)
            } else {
                None
            },
            x: event.x,
            y: event.y,
            clicks: event.clicks,
            shift: event.modifiers.shift,
            ctrl: event.modifiers.ctrl,
            alt: event.modifiers.alt,
        }
    }
}

/// A wheel or touchpad scroll over a component ([`NativeComponent::wheel`]).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Wheel {
    /// Where the pointer is (points, the component's coordinates).
    pub x: f32,
    /// Where, vertically.
    pub y: f32,
    /// How far to scroll the content (points; positive toward the end:
    /// right, down), as scroll views do.
    pub dx: f32,
    /// How far, vertically.
    pub dy: f32,
    /// The same in wheel notches (a mouse wheel's clicks): fractions from
    /// precision touchpads and high-resolution wheels.
    pub notches_x: f32,
    /// In notches, vertically.
    pub notches_y: f32,
    /// From a precision touchpad or a high-resolution wheel (not whole
    /// notches).
    pub precise: bool,
    /// Shift held.
    pub shift: bool,
    /// Ctrl held.
    pub ctrl: bool,
    /// Alt held.
    pub alt: bool,
}

/// What a component can tell its app. Cheap to clone; usable from any
/// thread.
#[derive(Clone)]
pub struct ComponentContext {
    id: NodeId,
    control: EngineControl,
    /// The surface's key and the UI thread it lives on, to draw again
    /// from any thread.
    surface: u64,
    ui: crate::window::UiThread,
}

impl std::fmt::Debug for ComponentContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentContext")
            .field("id", &self.id)
            .finish()
    }
}

impl ComponentContext {
    /// Emits event `name` with `data`: the handler `on<Name>` gets it.
    pub fn emit(&self, name: &str, data: JsonValue) {
        self.control.dispatch_event(
            self.id,
            EventKind::NativeEvent,
            EventPayload::Native {
                name: name.into(),
                data,
            },
        );
    }

    /// The component's own size (points): used where its style leaves a
    /// dimension open.
    pub fn set_size(&self, width: f32, height: f32) {
        self.control
            .set_component_size(self.id, Size::new(Points(width), Points(height)));
    }

    /// Moves NSH's keyboard focus to the stop after the component's view,
    /// as Tab from it would (from any thread): the component's own window
    /// calls it when Tab leaves its last control, as a WinUI island raises
    /// `TakeFocusRequested`. The focus wraps around to the first stop.
    pub fn focus_next(&self) {
        self.move_focus(false);
    }

    /// Moves NSH's keyboard focus to the stop before the component's view,
    /// as Shift + Tab from it would: Shift + Tab left its first control.
    pub fn focus_previous(&self) {
        self.move_focus(true);
    }

    fn move_focus(&self, back: bool) {
        let (key, id) = (self.surface, self.id);
        self.ui.invoke(move || {
            if let Some(surface) = Surface::by_key(key)
                && let Some(view) = surface.view(id)
            {
                // Outside the window's own events the input root is the
                // surface's: Tab moves among the stops of the window the
                // view is in, as it does from a key in it.
                let window = crate::app_window::window_of(&surface, &view);
                let _root = crate::app_window::enter(&surface, window);
                crate::input::tab_from(&surface, Some(&view), back);
            }
        });
    }

    /// What the component draws changed: its view draws again, only where
    /// it is (from any thread).
    pub fn redraw(&self) {
        let (key, id) = (self.surface, self.id);
        self.ui.invoke(move || {
            if let Some(surface) = Surface::by_key(key) {
                redraw_view(&surface, id);
            }
        });
    }
}

/// Draws again what the view of component `id` draws: its area alone in
/// whichever window hosts it ([`NshView::redraw`]). Does nothing once the
/// view has been unmounted (`MountItem::Delete` already damaged its old
/// area).
pub(crate) fn redraw_view(surface: &Surface, id: NodeId) {
    if let Some(view) = surface.view(id) {
        view.redraw();
    }
}

// Components may emit from any thread (their own callbacks, workers).
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<ComponentContext>();
};

/// Makes a component for an element, given its context.
pub type ComponentFactory = Rc<dyn Fn(ComponentContext) -> Box<dyn NativeComponent>>;

/// The components registered with a view (shared by its clones, so
/// registrations apply to elements created from then on).
#[derive(Clone, Default)]
pub struct Components {
    factories: Rc<RefCell<FxHashMap<Arc<str>, ComponentFactory>>>,
    /// Names already reported as unknown.
    missing: Rc<RefCell<FxHashSet<Arc<str>>>>,
}

impl std::fmt::Debug for Components {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set()
            .entries(self.factories.borrow().keys())
            .finish()
    }
}

impl Components {
    /// Registers `factory` under `name` (replacing an earlier one). Names
    /// under `nsh/` are NSH's own: registering one logs a warning and
    /// changes nothing.
    pub fn register(&self, name: &str, factory: ComponentFactory) {
        if nsh_core::platform::is_reserved_component(name) {
            log::warn!("native component `{name}` is not registered: names under `nsh/` are NSH's");
            return;
        }
        self.factories.borrow_mut().insert(name.into(), factory);
        self.missing.borrow_mut().remove(name);
    }

    /// The factory registered as `name`; `None` (logged once per name) if
    /// there is none.
    fn factory(&self, name: &Arc<str>) -> Option<ComponentFactory> {
        let factory = self.factories.borrow().get(name).cloned();
        if factory.is_none() && self.missing.borrow_mut().insert(name.clone()) {
            log::warn!(
                target: "js",
                "no native component is registered as `{name}`: it renders an empty view"
            );
        }
        factory
    }
}

/// The native controls of one surface.
#[derive(Default)]
pub(crate) struct NativeState {
    /// The components the app can use.
    components: RefCell<Components>,
    /// Where `asset:/` video sources are.
    asset_base: RefCell<Option<AssetBase>>,
    /// What the running app may reach (web view navigations).
    access: RefCell<Option<Arc<Access>>>,
    /// The application id: web views keep their data under it.
    app_id: RefCell<String>,
    /// The controls, by node.
    hosts: RefCell<FxHashMap<NodeId, Host>>,
}

impl NativeState {
    #[cfg(feature = "terminal")]
    pub(crate) fn needs_window_composition(&self) -> bool {
        self.hosts.borrow().values().any(|host| match host {
            #[cfg(feature = "webview")]
            Host::Web(_) => true,
            Host::PluginSurface(_) => true,
            Host::Component(item) => item.window.get().is_some(),
            #[cfg(feature = "media")]
            Host::Video(_) => false,
        })
    }

    /// Uses `components` (an [`crate::AppOptions`]'s registry).
    pub(crate) fn set_components(&self, components: Components) {
        *self.components.borrow_mut() = components;
    }

    /// The registry, to register in.
    pub(crate) fn components(&self) -> Components {
        self.components.borrow().clone()
    }

    /// Where `asset:/` sources resolve from now on.
    pub(crate) fn set_asset_base(&self, base: Option<AssetBase>) {
        *self.asset_base.borrow_mut() = base;
    }

    /// What the app that starts may reach: web views keep their top-level
    /// navigations within its `webview` capability.
    pub(crate) fn set_access(&self, access: Arc<Access>) {
        *self.access.borrow_mut() = Some(access);
    }

    /// What the running app may reach (all before an app starts): what
    /// its image loads check their redirects against.
    pub(crate) fn access(&self) -> Arc<Access> {
        self.access.borrow().clone().unwrap_or_default()
    }

    /// The application id ([`crate::AppOptions::app_id`]): web views keep
    /// their profile in `%LOCALAPPDATA%\<app id>\WebView2`.
    pub(crate) fn set_app_id(&self, app_id: &str) {
        *self.app_id.borrow_mut() = app_id.to_owned();
    }

    /// Drops every control (the app stopped): media stops playing, pages
    /// close.
    pub(crate) fn clear(&self) {
        let hosts = std::mem::take(&mut *self.hosts.borrow_mut());
        #[cfg(feature = "webview")]
        for host in hosts.values() {
            if let Host::Web(w) = host {
                w.shutdown();
            }
        }
        drop(hosts);
    }
}

/// What a native view holds.
enum Host {
    #[cfg(feature = "media")]
    Video(Rc<video::VideoItem>),
    #[cfg(feature = "webview")]
    Web(Rc<web::WebItem>),
    PluginSurface(Rc<crate::plugin_surface::PluginSurfaceHost>),
    #[cfg(not(feature = "webview"))]
    Web(Rc<WebUnavailable>),
    Component(Rc<ComponentItem>),
}

impl Host {
    fn item(&self) -> Rc<dyn Hosted> {
        match self {
            #[cfg(feature = "media")]
            Host::Video(v) => v.clone(),
            Host::Web(w) => w.clone(),
            Host::PluginSurface(p) => p.clone(),
            Host::Component(c) => c.clone(),
        }
    }

    fn component(&self) -> Option<Rc<ComponentItem>> {
        match self {
            Host::Component(c) => Some(c.clone()),
            _ => None,
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // The item may outlive its control in its view (a removal
        // animation keeps the view on screen a little longer): it shows the
        // last frame of a video, and a web view's page until the view is
        // not drawn anymore.
        match self {
            #[cfg(feature = "media")]
            Host::Video(v) => v.close(),
            #[cfg(feature = "webview")]
            Host::Web(w) => w.retire(),
            Host::PluginSurface(p) => p.close(),
            #[cfg(not(feature = "webview"))]
            Host::Web(_) => {}
            Host::Component(c) => c.close(),
        }
    }
}

/// Sets up a web view, video or component container.
pub(crate) fn create(surface: &Rc<Surface>, view: &NshView) {
    let id = view.id();
    #[cfg(not(feature = "media"))]
    if matches!(view.kind(), nsh_core::ViewKind::Video) {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            log::warn!("a Video shows nothing: this runtime was built without the feature `media`")
        });
    }
    let host = match view.kind() {
        #[cfg(feature = "media")]
        nsh_core::ViewKind::Video => Host::Video(video::VideoItem::new(surface, id)),
        #[cfg(feature = "webview")]
        nsh_core::ViewKind::WebView => Host::Web(web::WebItem::new(surface, view)),
        nsh_core::ViewKind::PluginSurface => {
            Host::PluginSurface(crate::plugin_surface::PluginSurfaceHost::new(surface, view))
        }
        #[cfg(not(feature = "webview"))]
        nsh_core::ViewKind::WebView => Host::Web(WebUnavailable::new()),
        _ => Host::Component(ComponentItem::new(surface, id, view)),
    };
    fill(view, &host.item());
    // Dropped outside the borrow: the replaced host's close reaches the
    // hosts map (`note_host_closed`).
    let replaced = surface.native.hosts.borrow_mut().insert(id, host);
    drop(replaced);
}

/// A view was deleted: its control stops (a removal animation may keep
/// the view on screen a little longer).
pub(crate) fn deleted(surface: &Rc<Surface>, view: &NshView) {
    let host = surface.native.hosts.borrow_mut().remove(&view.id());
    drop(host);
}

/// The surface's color scheme changed (`crate::system::environment_applied`):
/// every live web view updates its profile's preferred color scheme.
pub(crate) fn appearance_changed(surface: &Surface) {
    #[cfg(feature = "webview")]
    {
        let Ok(hosts) = surface.native.hosts.try_borrow() else {
            return;
        };
        let webs: Vec<_> = hosts
            .values()
            .filter_map(|host| match host {
                Host::Web(w) => Some(w.clone()),
                _ => None,
            })
            .collect();
        drop(hosts);
        for web in webs {
            web.apply_color_scheme();
        }
    }
    #[cfg(not(feature = "webview"))]
    let _ = surface;
}

/// The native window `hwnd` moved on screen (`WM_WINDOWPOSCHANGED` without
/// `SWP_NOMOVE`, or an embedded surface's host root window moved): every live
/// web view hosted in `hwnd` notifies its WebView2 controller so pop-ups
/// (select menus, tooltips) and IME candidates follow the window.
pub(crate) fn window_moved(surface: &Surface, hwnd: HWND) {
    #[cfg(feature = "webview")]
    {
        let Ok(hosts) = surface.native.hosts.try_borrow() else {
            return;
        };
        let webs: Vec<_> = hosts
            .values()
            .filter_map(|host| match host {
                Host::Web(w) if w.hwnd() == Some(hwnd) => Some(w.clone()),
                _ => None,
            })
            .collect();
        drop(hosts);
        for web in webs {
            web.notify_parent_window_position_changed(hwnd);
        }
    }
    #[cfg(not(feature = "webview"))]
    let _ = (surface, hwnd);
}

/// The node of `view` changed its background color: a web view updates its
/// default background (`WebItem::set_background`).
pub(crate) fn style_changed(surface: &Surface, view: &NshView) {
    #[cfg(feature = "webview")]
    {
        if view.kind() != nsh_core::ViewKind::WebView {
            return;
        }
        let Ok(hosts) = surface.native.hosts.try_borrow() else {
            return;
        };
        let Some(Host::Web(web)) = hosts.get(&view.id()) else {
            return;
        };
        let web = web.clone();
        drop(hosts);
        web.set_background(view.state().style.background_color);
    }
    #[cfg(not(feature = "webview"))]
    let _ = (surface, view);
}

/// Whether a hosted item in `surface`'s root window needs its
/// composition (a web view or a composed component): leaving an
/// embedding restores a composition only then, or when the surface
/// had one before.
pub(crate) fn has_composed_hosts(surface: &Surface) -> bool {
    // Borrowed (a host is being replaced): assume one remains.
    let Ok(hosts) = surface.native.hosts.try_borrow() else {
        return true;
    };
    hosts.values().any(|host| {
        if !host.item().composed() {
            return false;
        }
        let view = match host {
            #[cfg(feature = "webview")]
            Host::Web(w) => w.view(surface),
            Host::Component(c) => c.view.upgrade().or_else(|| surface.view(c.id)),
            _ => None,
        };
        view.is_some_and(|view| crate::app_window::is_root_window(surface, &view))
    })
}

/// `surface`'s composition became `composition` (its tree was nested
/// under a host window's portal, or put back on its own window,
/// [`Surface::embed_under`](crate::Surface::embed_under)): its web
/// views take portals on it, and its composed components bind anew on
/// it at their next frame.
pub(crate) fn composition_rebound(surface: &Rc<Surface>, composition: &Rc<Composition>) {
    #[cfg(not(feature = "webview"))]
    let _ = composition;
    #[cfg(feature = "webview")]
    let webs: Vec<_> = {
        let hosts = surface.native.hosts.borrow();
        hosts
            .values()
            .filter_map(|host| match host {
                Host::Web(w) => Some(w.clone()),
                _ => None,
            })
            .collect()
    };
    let components: Vec<_> = {
        let hosts = surface.native.hosts.borrow();
        hosts.values().filter_map(Host::component).collect()
    };
    #[cfg(feature = "webview")]
    for web in &webs {
        // Only the root window's composition changed: a web view in one
        // of the surface's own windows keeps its portal there.
        let in_root = web
            .view(surface)
            .is_some_and(|view| crate::app_window::is_root_window(surface, &view));
        if in_root {
            web.rebind_to(composition.clone());
        }
    }
    for item in &components {
        // Likewise only items bound to the root window's composition
        // rebind here. An unbound item rebinds when its view is in the
        // root window or it fell back there before.
        let bound_here = match item.composed.borrow().as_ref() {
            Some((owner, _, _)) => *owner == surface.hwnd(),
            None => {
                item.is_fallback(surface.hwnd())
                    || item
                        .view
                        .upgrade()
                        .and_then(|view| surface.view(view.id()))
                        .is_some_and(|view| crate::app_window::is_root_window(surface, &view))
            }
        };
        if !bound_here {
            continue;
        }
        item.clear_binding();
        item.fallback_owners
            .borrow_mut()
            .retain(|owner| *owner != surface.hwnd());
    }
}

/// The view's frame changed: its item fills it again.
pub(crate) fn resized(view: &NshView) {
    let mut s = view.state_mut();
    let rect = bounds(s.frame.size.width.0, s.frame.size.height.0);
    for native in &mut s.natives {
        native.rect = rect;
    }
}

/// `Events`: notifies a web view when its event mask changes so its
/// download-unavailable guard follows `onDownload` / `onDownloadPending`.
pub(crate) fn events_changed(surface: &Surface, view: &NshView) {
    #[cfg(feature = "webview")]
    if view.kind() == nsh_core::ViewKind::WebView
        && let Some(web) = web_item(surface, view.id())
    {
        web.events_changed();
    }
    #[cfg(not(feature = "webview"))]
    let _ = (surface, view);
}

/// `NativeProps`.
pub(crate) fn props(surface: &Rc<Surface>, view: &NshView, props: &NativeProps) {
    let host = surface
        .native
        .hosts
        .borrow()
        .get(&view.id())
        .map(Host::item_ref);
    match (host, props) {
        #[cfg(feature = "media")]
        (Some(HostRef::Video(video)), NativeProps::Video(p)) => {
            let base = surface.native.asset_base.borrow().clone();
            video.set(surface, p, base.as_ref());
        }
        #[cfg(feature = "webview")]
        (Some(HostRef::Web(web)), NativeProps::WebView(p)) => web.set(surface, view, p),
        (Some(HostRef::PluginSurface(plugin)), NativeProps::PluginSurface(p)) => {
            plugin.set(p);
        }
        // Nothing to configure on the placeholder.
        #[cfg(not(feature = "webview"))]
        (Some(HostRef::Web), NativeProps::WebView(_)) => {}
        _ => log::debug!("native: props for a view of another kind"),
    }
}

/// `Component`.
pub(crate) fn component(surface: &Rc<Surface>, view: &NshView, name: &Arc<str>) {
    let factory = surface.native.components.borrow().factory(name);
    let Some(factory) = factory else { return };
    let mut control = None;
    surface.control(|c| control = Some(c.clone()));
    let Some(control) = control else { return };
    let item = match surface.native.hosts.borrow().get(&view.id()) {
        Some(Host::Component(item)) => item.clone(),
        _ => return,
    };
    // Made with no borrow held: the app's code may reach the surface.
    let made = factory(ComponentContext {
        id: view.id(),
        control,
        surface: surface.key(),
        ui: surface.ui_thread(),
    });
    if item.closed.get() {
        return;
    }
    // The previous component's embedded surface, if any, goes back onto
    // its own window whether or not this component brings a window —
    // unless it brings the same window again, which keeps its binding.
    let incoming = made.window();
    let same_window = item
        .embedded
        .borrow()
        .as_ref()
        .is_some_and(|old| incoming == Some(old.hwnd()));
    if !same_window && let Some(old) = item.embedded.borrow_mut().take() {
        item.clear_binding();
        if old
            .embedded_in()
            .is_some_and(|(host, _)| host.upgrade().is_some_and(|h| Rc::ptr_eq(&h, surface)))
            && !old.leave_embedded()
        {
            // Still nested: keep tracking it rather than strand it.
            *item.embedded.borrow_mut() = Some(old);
        }
    }
    if let Some(hwnd) = made.window() {
        // A child of the window its view shows in (it moves with the view
        // to another window, [`ComponentItem::placed_in`]).
        let parent = crate::app_window::hwnd_showing(surface, view);
        item.window.set(Some(hwnd));
        item.focus_watch
            .set(crate::keyboard::FocusWatch::new(surface, view, hwnd));
        if adopt(parent, hwnd) {
            item.parent.set(Some(parent));
        }
        // An `AppView`'s window behind `window()`: its tree stacks in
        // this window's composition like a web view's page, its window
        // kept for input alone ([`ComponentItem::bind_embedded`]). One
        // embedded surface has one host view: a window already nested
        // under another stays a plain child window here.
        if let Some(child) = crate::window::embedded_surface(hwnd)
            && !Rc::ptr_eq(&child, surface)
        {
            let tracked = item
                .embedded
                .borrow()
                .as_ref()
                .is_some_and(|e| Rc::ptr_eq(e, &child));
            if tracked {
                // Same window brought again: its binding stands.
            } else {
                if child.is_embedded() {
                    // Shown under another view right now: tracked here
                    // so nesting takes over when that view lets go
                    // (bind retries, then falls back for this owner).
                    log::warn!(
                        "native: an embedded AppView's window is already shown in another view"
                    );
                }
                *item.embedded.borrow_mut() = Some(child);
            }
        }
    }
    item.composes
        .set(made.composed() || item.embedded.borrow().is_some());
    *item.component.borrow_mut() = Some(made);
    view.changed();
}

/// `ComponentProps`.
pub(crate) fn component_props(
    surface: &Rc<Surface>,
    view: &NshView,
    props: &[(Arc<str>, Option<JsonValue>)],
) {
    let Some(item) = component_item(surface, view.id()) else {
        return;
    };
    // Taken out while the app's code runs, so it may reach the surface.
    if item
        .with_component(|component| {
            for (name, value) in props {
                component.set_prop(name, value.as_ref());
            }
        })
        .is_some()
    {
        view.changed();
    }
}

/// A command for a web view, video or component.
pub(crate) fn command(surface: &Rc<Surface>, view: &NshView, command: &Command) {
    let host = surface
        .native
        .hosts
        .borrow()
        .get(&view.id())
        .map(Host::item_ref);
    match (host, command) {
        #[cfg(feature = "media")]
        (Some(HostRef::Video(video)), Command::Seek(seconds)) => video.seek(*seconds),
        #[cfg(feature = "media")]
        (Some(HostRef::Video(video)), Command::CaptureFrame { request, time }) => {
            video.capture_frame(surface, request, *time);
        }
        #[cfg(feature = "webview")]
        (Some(HostRef::Web(web)), _) => web.command(command),
        (Some(HostRef::PluginSurface(plugin)), Command::PluginMessage(data)) => {
            if is_plugin_attached(view) {
                plugin.reconcile(true, view.state().frame.size);
            }
            plugin.send_message(data.clone());
        }
        (Some(HostRef::PluginSurface(plugin)), Command::PluginBinary(bytes)) => {
            if is_plugin_attached(view) {
                plugin.reconcile(true, view.state().frame.size);
            }
            plugin.send_binary(bytes.clone());
        }
        #[cfg(not(feature = "webview"))]
        (Some(HostRef::Web), _) => {}
        (Some(HostRef::Component(item)), Command::Native { name, args }) => {
            item.with_component(|component| component.command(name, args));
        }
        _ => {}
    }
}

/// A host's item, cloned out of the map so that no borrow of it is held
/// while the control runs.
enum HostRef {
    #[cfg(feature = "media")]
    Video(Rc<video::VideoItem>),
    #[cfg(feature = "webview")]
    Web(Rc<web::WebItem>),
    PluginSurface(Rc<crate::plugin_surface::PluginSurfaceHost>),
    #[cfg(not(feature = "webview"))]
    Web,
    Component(Rc<ComponentItem>),
}

impl Host {
    fn item_ref(&self) -> HostRef {
        match self {
            #[cfg(feature = "media")]
            Host::Video(v) => HostRef::Video(v.clone()),
            #[cfg(feature = "webview")]
            Host::Web(w) => HostRef::Web(w.clone()),
            Host::PluginSurface(p) => HostRef::PluginSurface(p.clone()),
            #[cfg(not(feature = "webview"))]
            Host::Web(_) => HostRef::Web,
            Host::Component(c) => HostRef::Component(c.clone()),
        }
    }
}

pub(crate) fn plugins(surface: &Surface) -> Vec<Rc<crate::plugin_surface::PluginSurfaceHost>> {
    surface
        .native
        .hosts
        .borrow()
        .values()
        .filter_map(|h| match h {
            Host::PluginSurface(p) => Some(p.clone()),
            _ => None,
        })
        .collect()
}

pub(crate) fn sync_plugin_environment(surface: &Surface, env: nsh_core::platform::Environment) {
    for plugin in plugins(surface) {
        plugin.sync_environment(env);
    }
}

pub(crate) fn sync_plugin_tokens(surface: &Surface, tokens: Option<nsh_engine::Tokens>) {
    for plugin in plugins(surface) {
        plugin.sync_tokens(tokens.clone());
    }
}

fn is_plugin_attached(view: &NshView) -> bool {
    let mut at = Some(view.clone());
    while let Some(v) = at {
        if v.state().live.as_ref().is_some_and(|l| l.dying()) {
            return false;
        }
        if v.id() == nsh_core::ROOT_ID {
            return true;
        }
        if v.kind() == nsh_core::ViewKind::Modal {
            return v.attached();
        }
        at = v.parent_view();
    }
    false
}

pub(crate) fn removing(surface: &Surface, ancestor: &NshView) {
    for plugin in plugins(surface) {
        let in_subtree =
            plugin.id() == ancestor.id() || plugin.view().is_some_and(|v| v.is_under(ancestor));
        if in_subtree {
            plugin.detach();
        }
    }
}

pub(crate) fn end_batch(surface: &Surface) {
    for plugin in plugins(surface) {
        let view = plugin.view();
        let attached = view.as_ref().is_some_and(is_plugin_attached);
        let size = view.map(|v| v.state().frame.size).unwrap_or_default();
        plugin.reconcile(attached, size);
    }
}

pub(crate) fn plugin_child(surface: &Surface, view: &NshView) -> Option<Rc<Surface>> {
    match surface.native.hosts.borrow().get(&view.id()) {
        Some(Host::PluginSurface(plugin)) => plugin.child(),
        _ => None,
    }
}

/// Find the direct child, even when a renderer nested inside it took
/// the press. Its view may already have moved to another window before
/// the next frame reparents the HWND.
pub(crate) fn component_at(surface: &Surface, owner: HWND, at: POINT) -> Option<NodeId> {
    // SAFETY: a hit test on this window without messaging the child.
    let child = unsafe {
        ChildWindowFromPointEx(
            owner,
            at,
            CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
        )
    };
    if child.is_invalid() || child == owner {
        return None;
    }
    let root = surface.input_root();
    let hosts = surface.native.hosts.try_borrow().ok()?;
    hosts.values().find_map(|host| {
        let item = host.component()?;
        (item.window.get() == Some(child)
            && item.parent.get() == Some(owner)
            && item.view.upgrade()?.is_under(&root))
        .then_some(item.id)
    })
}

/// Return the keyboard to a windowless field, dialog or modal when a hosted
/// child (including an out-of-process WebView2) of its own window has it.
pub(crate) fn take_keyboard(surface: &Surface, window: NodeId) {
    let hwnd = if window == nsh_core::ROOT_ID {
        if surface.portal.get().is_some() && !crate::text_input::window_active_in(surface, window) {
            return;
        }
        surface.display_hwnd()
    } else if let Some(hwnd) = crate::app_window::hwnd_of(surface, window) {
        hwnd
    } else {
        return;
    };
    crate::window::reclaim_keyboard(hwnd);
}

/// Notifies visible WebView2 controllers hosted in `hwnd` that their host
/// window moved on screen so WebView2 popups and IME candidate windows follow.
pub(crate) fn window_position_changed(surface: &Surface, hwnd: HWND) {
    #[cfg(feature = "webview")]
    {
        let items: Vec<_> = surface
            .native
            .hosts
            .borrow()
            .values()
            .filter_map(|host| match host {
                Host::Web(item) if item.is_hosted_in(hwnd) => Some(item.clone()),
                _ => None,
            })
            .collect();
        for item in items {
            item.parent_moved();
        }
    }
    #[cfg(not(feature = "webview"))]
    let _ = (surface, hwnd);
}

/// Refreshes WebView2 rasterization scale for visible pages hosted in `hwnd`
/// after a DPI change, even when client-relative physical bounds are unchanged.
pub(crate) fn dpi_changed(surface: &Surface, hwnd: HWND) {
    #[cfg(feature = "webview")]
    {
        let items: Vec<_> = surface
            .native
            .hosts
            .borrow()
            .values()
            .filter_map(|host| match host {
                Host::Web(item) if item.is_hosted_in(hwnd) => Some(item.clone()),
                _ => None,
            })
            .collect();
        for item in items {
            item.dpi_changed();
        }
    }
    #[cfg(not(feature = "webview"))]
    let _ = (surface, hwnd);
}

/// The web view of node `id`.
#[cfg(feature = "webview")]
fn web_item(surface: &Surface, id: NodeId) -> Option<Rc<web::WebItem>> {
    match surface.native.hosts.borrow().get(&id) {
        Some(Host::Web(item)) => Some(item.clone()),
        _ => None,
    }
}

/// Whether any active WebView2 inside `window` currently holds keyboard focus
/// (even when the view is not a focus stop and therefore not in
/// `keyboard::focused_in`).
pub(crate) fn web_focused_in(surface: &Surface, window: NodeId) -> bool {
    #[cfg(feature = "webview")]
    {
        surface
            .native
            .hosts
            .borrow()
            .values()
            .any(|host| matches!(host, Host::Web(item) if item.is_focused_in(surface, window)))
    }
    #[cfg(not(feature = "webview"))]
    {
        let _ = (surface, window);
        false
    }
}

/// Whether view `id` holds a made component (its animated props wait until
/// it does).
pub(crate) fn has_component(surface: &Surface, id: NodeId) -> bool {
    component_item(surface, id).is_some_and(|item| item.component.borrow().is_some())
}

/// Bound props that moved (`Animator::write_components`): handed to their
/// components.
pub(crate) fn component_animated(
    surface: &Surface,
    moved: Vec<(NodeId, Arc<str>, nsh_core::animation::AnimatedPropValue)>,
) {
    use nsh_core::animation::AnimatedPropValue;
    for (id, name, value) in moved {
        let Some(item) = component_item(surface, id) else {
            continue;
        };
        // Taken out while the app's code runs, so it may reach the surface.
        item.with_component(|component| match value {
            AnimatedPropValue::Number(n) => component.set_animated_number(&name, n),
            AnimatedPropValue::Color(argb) => component.set_animated_color(&name, argb),
            _ => {}
        });
    }
}

fn component_item(surface: &Surface, id: NodeId) -> Option<Rc<ComponentItem>> {
    match surface.native.hosts.borrow().get(&id) {
        Some(Host::Component(item)) => Some(item.clone()),
        _ => None,
    }
}

/// Hosts `item` in `view`, filling it ([`resized`] follows the frame).
fn fill(view: &NshView, item: &Rc<dyn Hosted>) {
    let frame = view.state().frame;
    view.set_native(item, bounds(frame.size.width.0, frame.size.height.0));
}

fn bounds(width: f32, height: f32) -> Bounds<Points> {
    Bounds {
        origin: Point {
            x: Points(0.0),
            y: Points(0.0),
        },
        size: Size {
            width: Points(width),
            height: Points(height),
        },
    }
}

/// The view of node `id`.
fn view_of(surface: &Surface, id: NodeId) -> Option<NshView> {
    surface.view(id)
}

/// Nesting retries asked for with a redraw before falling back.
const EMBED_RETRIES: u32 = 3;

/// A registered component in its container.
struct ComponentItem {
    surface: Weak<Surface>,
    id: NodeId,
    /// Weak handle to the hosting view so placement avoids redundant
    /// `surface.views` hash lookups while the component is live (`Host::drop`
    /// closes components synchronously on `MountItem::Delete`).
    view: crate::view::WeakView,
    /// `None` until named (or when no factory has the name), and while the
    /// app's code runs.
    component: RefCell<Option<Box<dyn NativeComponent>>>,
    /// The component's own window.
    window: Cell<Option<HWND>>,
    focus_watch: Cell<Option<crate::keyboard::FocusWatch>>,
    /// The window it is a child of: the one its view shows in.
    parent: Cell<Option<HWND>>,
    placement: Placement,
    /// The component brings a visual ([`NativeComponent::composed`]).
    composes: Cell<bool>,
    /// Set by [`Self::close`]; prevents an in-flight callback from restoring a
    /// component that was closed re-entrantly.
    closed: Cell<bool>,
    /// Windows where composition failed, `visual()` returned `None`, or the
    /// component returned a cached visual belonging to another window: those
    /// windows fall back to `draw()` without losing an earlier window's binding
    /// on a round-trip move.
    fallback_owners: RefCell<Vec<HWND>>,
    /// The most recently accepted `(composition_id, visual)` returned by
    /// `component.visual(...)`. Retaining only this single visual handle
    /// prevents COM address reuse across an origin-window close while never
    /// accumulating old visuals/swap chains across repeated A↔B rebinds.
    last_visual_origin: RefCell<Option<(u64, IDCompositionVisual2)>>,
    /// Its owning HWND, composition, and visual once drawn in a window
    /// (kept: the window composes while it holds it).
    composed: RefCell<Option<(HWND, Rc<Composition>, IDCompositionVisual2)>>,
    /// The embedded surface its window is ([`crate::window::embedded_surface`]),
    /// when the component brings an `AppView`'s window: its tree is then
    /// nested in this window's composition under `portal`.
    embedded: RefCell<Option<Rc<Surface>>>,
    /// The portal its embedded surface's tree hangs under, while bound.
    portal: RefCell<Option<Rc<crate::compose::Portal>>>,
    /// Nesting retries already asked for with a redraw (see `bind`).
    embed_retries: Cell<u32>,
}

impl ComponentItem {
    fn new(surface: &Rc<Surface>, id: NodeId, view: &NshView) -> Rc<ComponentItem> {
        Rc::new(ComponentItem {
            surface: Rc::downgrade(surface),
            id,
            view: view.downgrade(),
            component: RefCell::new(None),
            window: Cell::new(None),
            focus_watch: Cell::new(None),
            parent: Cell::new(None),
            placement: Placement::default(),
            composes: Cell::new(false),
            closed: Cell::new(false),
            fallback_owners: RefCell::new(Vec::new()),
            last_visual_origin: RefCell::new(None),
            composed: RefCell::new(None),
            embedded: RefCell::default(),
            portal: RefCell::default(),
            embed_retries: Cell::new(0),
        })
    }

    /// Drops the composed binding (visual, portal, origin record):
    /// fallback owners are each caller's to retain or clear.
    fn clear_binding(&self) {
        self.composed.borrow_mut().take();
        self.portal.borrow_mut().take();
        self.last_visual_origin.borrow_mut().take();
    }

    /// Whether `child` is nested under this item's surface and view.
    fn nested_here(&self, child: &Surface, surface: &Rc<Surface>) -> bool {
        child.is_embedded()
            && child.embedded_in().is_some_and(|(host, id)| {
                id == self.id && host.upgrade().is_some_and(|h| Rc::ptr_eq(&h, surface))
            })
    }

    /// Takes the component out while `f` runs so re-entrant callbacks cannot
    /// double-borrow `self.component`; drops it on return if [`Self::close`]
    /// ran meanwhile.
    fn with_component<R>(&self, f: impl FnOnce(&mut dyn NativeComponent) -> R) -> Option<R> {
        let mut slot = self.component.try_borrow_mut().ok()?;
        let mut component = slot.take()?;
        drop(slot);
        let result = f(component.as_mut());
        if !self.closed.get() {
            *self.component.borrow_mut() = Some(component);
        }
        Some(result)
    }

    /// Gives Win32 keyboard focus back to the parent window when the
    /// component's child window (or one of its descendants) still holds it.
    fn release_child_focus(&self, own: HWND) {
        let Some(parent) = self.parent.get() else {
            return;
        };
        // SAFETY: plain calls on this thread's windows.
        unsafe {
            let focus = GetFocus();
            if !focus.is_invalid() && (focus == own || IsChild(own, focus).as_bool()) {
                let _ = SetFocus(Some(parent));
            }
        }
    }

    /// Asks the component for its visual on the composition of `owner` (the
    /// window its view is in); rebinds if previously bound to another window.
    /// False while it is in none, or when it has no visual (then it is drawn
    /// instead).
    fn bind(&self, surface: &Rc<Surface>, owner: HWND) -> bool {
        if self.closed.get() {
            return false;
        }
        if self
            .composed
            .borrow()
            .as_ref()
            .is_some_and(|(h, _, _)| *h == owner)
        {
            // An embedded surface detached by another path (its host
            // window closing, a second embedder) must be nested again
            // rather than trusted as still bound: bound means nested
            // under this surface and view specifically.
            let nested = self
                .embedded
                .borrow()
                .as_ref()
                .is_none_or(|child| self.nested_here(child, surface));
            if nested {
                return true;
            }
            self.clear_binding();
            self.fallback_owners.borrow_mut().retain(|h| *h != owner);
        }
        let Some(view) = self
            .view
            .upgrade()
            .or_else(|| view_of(surface, self.id))
            .filter(NshView::attached)
        else {
            return false;
        };
        if crate::app_window::hwnd_showing(surface, &view) != owner {
            return false;
        }
        let window = crate::app_window::window_of(surface, &view);
        let made = if window == nsh_core::ROOT_ID {
            surface.compose()
        } else {
            crate::app_window::compose(surface, window).map(|(_, c)| c)
        };
        let composition = match made {
            Ok(c) => c,
            Err(err) => {
                log::warn!("native: a component cannot compose: {err}");
                self.mark_fallback_owner(owner);
                view.changed();
                return false;
            }
        };
        let embedded_child = self.embedded.borrow().clone();
        let visual: Option<IDCompositionVisual2> = if let Some(child) = &embedded_child {
            match self.bind_embedded(child, surface, &composition) {
                Ok(portal) => {
                    let visual = portal.visual().clone();
                    if !self.closed.get() {
                        *self.portal.borrow_mut() = Some(portal);
                    }
                    Some(visual)
                }
                // Another view holds the child: not this owner's failure
                // to retry boundedly or fall back from — register as
                // waiting (its let-go wakes this surface) and stay
                // hidden until then.
                Err(crate::surface::EmbedRefusal::HeldByOther) => {
                    if !self.closed.get() {
                        child.note_host_waiting(surface);
                    }
                    return false;
                }
                Err(crate::surface::EmbedRefusal::Cycle) => {
                    log::warn!("native: an embedded AppView would nest in a cycle");
                    if !self.closed.get() {
                        self.mark_fallback_owner(owner);
                        view.changed();
                    }
                    return false;
                }
                Err(
                    crate::surface::EmbedRefusal::Busy | crate::surface::EmbedRefusal::Failed(_),
                ) => None,
            }
        } else {
            match self.with_component(|component| component.visual(composition.device())) {
                Some(visual) => visual,
                // Component not made yet: the next frame binds again.
                None => return false,
            }
        };
        if embedded_child.is_some() && visual.is_none() {
            // Nesting failed transiently (logged in `bind_embedded`):
            // ask for a redraw to retry, bounded; then fall back to the
            // plain window placement for this owner.
            if self.embed_retries.get() < EMBED_RETRIES {
                if !self.closed.get() {
                    self.embed_retries.set(self.embed_retries.get() + 1);
                    view.changed();
                }
            } else if !self.closed.get() {
                self.mark_fallback_owner(owner);
                view.changed();
            }
            return false;
        }
        if self.closed.get() {
            return false;
        }
        let target_id = composition.id();
        // An embedded portal's visual is made here on `composition`'s
        // device: never foreign.
        let foreign_visual =
            embedded_child.is_none()
                && visual.as_ref().is_some_and(|visual| {
                    let raw = visual.as_raw();
                    let foreign = self.last_visual_origin.borrow().as_ref().is_some_and(
                        |(origin_id, prev)| prev.as_raw() == raw && *origin_id != target_id,
                    );
                    if !foreign {
                        *self.last_visual_origin.borrow_mut() = Some((target_id, visual.clone()));
                    }
                    foreign
                });
        let Some(visual) = visual else {
            self.composed.borrow_mut().take();
            self.mark_fallback_owner(owner);
            view.changed();
            return false;
        };
        if foreign_visual {
            log::warn!(
                "native: component returned a visual created for another window composition"
            );
            self.mark_fallback_owner(owner);
            view.changed();
            return false;
        }
        self.embed_retries.set(0);
        self.fallback_owners.borrow_mut().retain(|&h| h != owner);
        *self.composed.borrow_mut() = Some((owner, composition, visual));
        // The window draws again with it in its composition.
        view.changed();
        true
    }

    /// Nests `child`'s tree under a new portal on `composition`
    /// ([`Surface::embed_under`](crate::Surface::embed_under)). The
    /// child's tree is untouched on failure.
    fn bind_embedded(
        &self,
        child: &Rc<Surface>,
        surface: &Rc<Surface>,
        composition: &Rc<Composition>,
    ) -> Result<Rc<crate::compose::Portal>, crate::surface::EmbedRefusal> {
        let portal = Rc::new(
            crate::compose::Portal::new(composition.clone()).map_err(|err| {
                log::warn!("native: no portal for an embedded AppView: {err}");
                crate::surface::EmbedRefusal::Failed(err)
            })?,
        );
        match child.embed_under(surface, self.id, composition, &portal) {
            Ok(()) => Ok(portal),
            Err(err) => {
                if let crate::surface::EmbedRefusal::Failed(inner) = &err {
                    log::warn!("native: an embedded AppView cannot nest in this window: {inner}");
                }
                Err(err)
            }
        }
    }

    fn notify_placement(&self) {
        self.with_component(|component| component.window_placed(self.placement.current()));
    }

    fn hide_placement(&self) {
        if self.placement.last.take().is_some() {
            self.notify_placement();
        }
    }

    /// Whether composition fell back to drawing for `owner`.
    fn is_fallback(&self, owner: HWND) -> bool {
        self.fallback_owners.borrow().contains(&owner)
    }

    fn mark_fallback_owner(&self, owner: HWND) {
        let mut owners = self.fallback_owners.borrow_mut();
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }

    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.clear_binding();
        if let Some(surface) = self.surface.upgrade() {
            surface.note_host_closed();
        }
        if let Some(child) = self.embedded.take() {
            // Detached without drawing: this window is hidden below and
            // the component dropped, so a frame on the child's own
            // window would only flash.
            child.detach_embedded();
        }
        self.fallback_owners.borrow_mut().clear();
        drop(self.focus_watch.take());
        let was_focused = self
            .surface
            .upgrade()
            .zip(self.view.upgrade())
            .is_some_and(|(surface, view)| crate::keyboard::take_focused_hosted(&surface, &view));
        let mut component = self
            .component
            .try_borrow_mut()
            .ok()
            .and_then(|mut slot| slot.take());
        if was_focused && let Some(component) = component.as_mut() {
            component.blur();
        }
        if let Some(hwnd) = self.window.take() {
            self.release_child_focus(hwnd);
            // SAFETY: plain calls on a window the component made; it
            // destroys it when it drops.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        // Dropped here: the component's window goes with it.
        drop(component);
    }
}

impl Hosted for ComponentItem {
    fn focus(&self, direction: FocusDirection) -> bool {
        self.with_component(|component| component.focus(direction))
            .unwrap_or(false)
    }

    fn blur(&self) {
        self.with_component(|component| component.blur());
        // Keys come back to the window the view is in, as when Tab leaves
        // a web view's page: a field focused next is windowless.
        if let Some(own) = self.window.get() {
            self.release_child_focus(own);
        }
    }

    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        self.with_component(|component| {
            cx.push_clip_rect(0.0, 0.0, size.0, size.1);
            component.draw(cx.dc, size);
            cx.pop();
        });
    }

    fn clips_to_bounds(&self) -> bool {
        // A Direct2D-only component draws clipped to its rectangle
        // (`push_clip_rect` in `draw`); one with a child HWND or a
        // DirectComposition visual (`composes`) needs placement updates
        // (`window_placed` / `placed`) even when clipped or off-screen.
        self.window.get().is_none() && !self.composes.get()
    }

    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        // By default touches go to the view (presses, gestures, the
        // responder system); a component's own window gets its input from
        // Windows. Not while its own code runs.
        self.with_component(|c| c.hit(x, y, size)).unwrap_or(false)
    }

    fn accepts_aux_buttons(&self) -> bool {
        true
    }

    fn pointer(&self, event: &crate::view::ItemPointer) -> bool {
        self.with_component(|component| component.pointer(&Pointer::new(event)))
            .unwrap_or(false)
    }

    fn cursor(&self, x: f32, y: f32) -> Option<crate::input::Cursor> {
        let cursor = self.with_component(|c| c.cursor(x, y))??;
        crate::input::css_cursor(cursor)
    }

    fn composed(&self) -> bool {
        self.composes.get() && !self.closed.get()
    }

    fn composed_in(&self, owner: HWND) -> bool {
        self.composes.get()
            && !self.closed.get()
            && (owner.is_invalid() || !self.is_fallback(owner))
    }

    fn visual(&self) -> Option<IDCompositionVisual2> {
        self.composed.borrow().as_ref().map(|(_, _, v)| v.clone())
    }

    fn keeps_child_window(&self) -> bool {
        self.embedded.borrow().is_some()
    }

    fn wants_clips(&self) -> bool {
        self.embedded.borrow().is_some()
    }

    fn compose_at_in(
        &self,
        owner: HWND,
        at: Option<&crate::compose::Placement>,
        clips: &[crate::compose::RoundedClip],
    ) -> bool {
        if at.is_none() {
            if self
                .composed
                .borrow()
                .as_ref()
                .is_some_and(|(bound, _, _)| *bound != owner)
            {
                return false;
            }
            if let Some(portal) = self.portal.borrow().clone() {
                portal.hidden();
            }
            self.with_component(|component| component.placed(None));
            return false;
        }
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        // The embedded surface lays out at the placement's size from
        // its first nested frame, not merely once its window is sized
        // by the next placement.
        if let Some(at) = at {
            let child = self.embedded.borrow().clone();
            if let Some(child) = child {
                let pixels = (at.size.0.max(1) as u32, at.size.1.max(1) as u32);
                let child_scale = crate::window::dpi(child.hwnd()) as f32 / 96.0;
                if child.pixel_size() != pixels || child.scale() != child_scale {
                    // Every frame: `sync_size` skips embedded surfaces, so
                    // scale drift is corrected only here, at the child's DPI.
                    child.resized(pixels, child_scale);
                }
            }
        }
        if !self.bind(&surface, owner) {
            return false;
        }
        if let Some(portal) = self.portal.borrow().clone()
            && let Some(at) = at
        {
            portal.place(at, clips);
        }
        self.with_component(|component| component.placed(at.copied()));
        self.composed
            .borrow()
            .as_ref()
            .is_some_and(|(bound, _, _)| *bound == owner)
    }

    fn compose_at(
        &self,
        at: Option<&crate::compose::Placement>,
        clips: &[crate::compose::RoundedClip],
    ) {
        let owner = self
            .surface
            .upgrade()
            .and_then(|s| {
                self.view
                    .upgrade()
                    .or_else(|| view_of(&s, self.id))
                    .map(|v| crate::app_window::hwnd_showing(&s, &v))
            })
            .unwrap_or_default();
        let _ = self.compose_at_in(owner, at, clips);
    }

    fn placed_in(&self, owner: HWND, rect: Option<RECT>) {
        let (Some(hwnd), Some(surface)) = (self.window.get(), self.surface.upgrade()) else {
            return;
        };
        if rect.is_none() {
            // Ignore a late `placed_in(old_owner, None)` ONLY after another
            // window has actually adopted this child HWND (`parent != owner`).
            // If the view moved into a hidden subtree in another window that
            // has not painted/adopted it yet, `parent` is still `owner` and
            // `owner` MUST hide the child instead of stranding it visible.
            if self.parent.get().is_some_and(|p| p != owner) {
                return;
            }
            if self.placement.apply(&surface, owner, None, hwnd, None) {
                self.notify_placement();
            }
            return;
        }
        // Accept fresh positive placements ONLY from the view's current window
        // so a stale rect from an old window cannot overwrite or hide it.
        let Some(view) = self
            .view
            .upgrade()
            .or_else(|| view_of(&surface, self.id))
            .filter(NshView::attached)
        else {
            return;
        };
        let parent = crate::app_window::hwnd_showing(&surface, &view);
        if parent != owner {
            return;
        }
        // An embedded surface not nested under this item shows nothing
        // on its own window here: its picture comes through the portal
        // once bound, and a frame of its own target would cover the
        // host until then. Checked before adopting, so a window nested
        // under another view is never stolen by this placement. An
        // owner that fell back after bounded retries instead places the
        // window plainly (its child is nested nowhere then).
        let pending_embed = self.embedded.borrow().as_ref().is_some_and(|child| {
            !self.nested_here(child, &surface) && (!self.is_fallback(owner) || child.is_embedded())
        });
        if pending_embed {
            if self.placement.apply(&surface, owner, None, hwnd, None) {
                self.notify_placement();
            }
            return;
        }
        if self.parent.get() != Some(parent) {
            if !adopt(parent, hwnd) {
                // `adopt` hid the child before failing `SetParent`; clear
                // cached placement so returning to the previous owner at the
                // same rectangle still runs `SetWindowPos(..., SWP_SHOWWINDOW)`.
                self.hide_placement();
                return;
            }
            self.parent.set(Some(parent));
            self.hide_placement();
        }
        if self
            .placement
            .apply(&surface, owner, Some(&view), hwnd, rect)
        {
            self.notify_placement();
        }
    }

    fn placed(&self, rect: Option<RECT>) {
        let owner = self
            .surface
            .upgrade()
            .and_then(|s| view_of(&s, self.id).map(|v| crate::app_window::hwnd_showing(&s, &v)))
            .or_else(|| self.parent.get())
            .unwrap_or_default();
        self.placed_in(owner, rect);
    }

    fn wheel(&self, x: f32, y: f32, event: &crate::input::WheelEvent) -> bool {
        // Not while its own code runs (it asked for something that scrolls).
        self.with_component(|component| {
            let notch_x = crate::window::chars_per_notch() * 16.0;
            let notch_y = crate::window::lines_per_notch() * 16.0;
            component.wheel(&Wheel::new(x, y, event, notch_x, notch_y))
        })
        .unwrap_or(false)
    }
}

impl Wheel {
    /// `event` at `(x, y)` (component coordinates), `notch_x` points to a
    /// horizontal notch and `notch_y` points to a vertical notch.
    fn new(x: f32, y: f32, event: &crate::input::WheelEvent, notch_x: f32, notch_y: f32) -> Self {
        Wheel {
            x,
            y,
            dx: event.dx,
            dy: event.dy,
            notches_x: event.dx / notch_x,
            notches_y: event.dy / notch_y,
            precise: event.precise,
            shift: event.modifiers.shift,
            ctrl: event.modifiers.ctrl,
            alt: event.modifiers.alt,
        }
    }
}

/// The native window `hwnd` of a window of the app's own is about to go:
/// the web views in it close (their views go with the window's root), and
/// the components' windows it holds go back to the main window, hidden, so
/// that they are not destroyed with it.
pub(crate) fn window_closing(surface: &Surface, hwnd: HWND) {
    #[cfg(feature = "webview")]
    {
        let webs: Vec<_> = surface
            .native
            .hosts
            .borrow()
            .values()
            .filter_map(|h| match h {
                Host::Web(w) if w.hwnd() == Some(hwnd) => {
                    let moved_to = w
                        .view(surface)
                        .filter(NshView::attached)
                        .map(|v| crate::app_window::hwnd_showing(surface, &v))
                        .filter(|&target| !target.is_invalid() && target != hwnd);
                    Some((w.clone(), moved_to))
                }
                _ => None,
            })
            .collect();
        for (web, moved_to) in webs {
            if let Some(target) = moved_to
                && web.rebind_for_closing(surface, target)
            {
                continue;
            }
            web.close();
        }
    }
    let components: Vec<_> = {
        let hosts = surface.native.hosts.borrow();
        hosts.values().filter_map(Host::component).collect()
    };
    let main = surface.hwnd();
    for item in components {
        item.fallback_owners.borrow_mut().retain(|&h| h != hwnd);
        if item
            .composed
            .borrow()
            .as_ref()
            .is_some_and(|(bound, _, _)| *bound == hwnd)
        {
            // The origin record stays: it is what rejects this window's
            // cached visual when the view returns elsewhere.
            item.composed.borrow_mut().take();
            item.portal.borrow_mut().take();
        }
        if item.parent.get() != Some(hwnd) {
            continue;
        }
        // Its tree leaves the dying window's composition before its
        // window is reparented and hidden below — unless it already
        // rebound into the destination window's composition (bound
        // there, `composed` taken above only for the dying window).
        let bound_elsewhere = item
            .composed
            .borrow()
            .as_ref()
            .is_some_and(|(bound, _, _)| *bound != hwnd);
        if !bound_elsewhere && let Some(child) = item.embedded.borrow().clone() {
            child.detach_embedded();
        }
        let reparented = if let Some(child) = item.window.get()
            && !main.is_invalid()
        {
            adopt(main, child)
        } else {
            false
        };
        item.parent.set(reparented.then_some(main));
        item.hide_placement();
    }
    for plugin in plugins(surface) {
        if plugin
            .child()
            .is_some_and(|child| child.display_hwnd() == hwnd)
        {
            plugin.detach();
        }
    }
}

/// Makes `child` (a window a component brought) a child of `parent`.
/// Returns true when `SetParent` succeeded.
pub(crate) fn adopt(parent: HWND, child: HWND) -> bool {
    // SAFETY: plain calls on live windows; the style change makes it a
    // child before it is reparented, as `SetParent` requires.
    unsafe {
        let style = GetWindowLongPtrW(child, GWL_STYLE) as u32;
        let style = (style & !WS_POPUP.0) | WS_CHILD.0 | WS_CLIPSIBLINGS.0;
        SetWindowLongPtrW(child, GWL_STYLE, style as isize);
        let ok = match SetParent(child, Some(parent)) {
            Ok(_) => true,
            Err(err) => {
                log::warn!("native: cannot host the component's window: {err}");
                false
            }
        };
        let _ = ShowWindow(child, SW_HIDE);
        ok
    }
}

/// Where a child window (a web view's, a component's) was last put: it
/// follows its view after every frame, and only moves when that changed.
#[derive(Default)]
struct Placement {
    /// The window rectangle, the shape it was cut to and the owner's scale
    /// (pixels per point); `None` while hidden.
    last: RefCell<Option<(RECT, Shape, f32)>>,
}

impl Placement {
    /// The placement last applied, as reported to the component.
    fn current(&self) -> Option<WindowPlacement> {
        let last = self.last.borrow();
        let (bounds, shape, scale) = last.as_ref()?;
        let radius = shape
            .outlines
            .iter()
            .flat_map(|(_, radii)| radii.iter().copied())
            .max()
            .unwrap_or(0);
        Some(WindowPlacement {
            bounds: *bounds,
            visible: shape.visible,
            radius,
            scale: *scale,
        })
    }

    /// Puts `hwnd` at `rect` (window pixels of `owner`, `None`: the view was
    /// not drawn), clipped to `owner`'s client area and its view's clipping
    /// ancestors and rounded with its corners. Returns whether the placement changed.
    fn apply(
        &self,
        surface: &Surface,
        owner: HWND,
        view: Option<&NshView>,
        hwnd: HWND,
        rect: Option<RECT>,
    ) -> bool {
        let shown = rect.and_then(|rect| {
            let view = view?;
            let (shape, scale) = clip(surface, owner, view, rect)?;
            Some((rect, shape, scale))
        });
        let size = |r: &RECT| (r.right - r.left, r.bottom - r.top);
        if shown == *self.last.borrow() {
            return false;
        }
        *self.last.borrow_mut() = shown.clone();
        let Some((rect, shape, _)) = shown else {
            // SAFETY: a plain call on a live window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return true;
        };
        let (w, h) = size(&rect);
        // SAFETY: plain GDI and window calls on a live window; the region
        // belongs to the window once set (and is deleted otherwise).
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                rect.left,
                rect.top,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOZORDER,
            );
            if shape.covers(rect) {
                SetWindowRgn(hwnd, None, true);
            } else {
                let region = shape.region(rect.left, rect.top);
                if SetWindowRgn(hwnd, Some(region), true) == 0 {
                    let _ = DeleteObject(region.into());
                }
            }
        }
        true
    }
}

/// The shape of `rect` (the view's window rectangle in `owner` pixels) that
/// `owner`'s client bounds, its clipping ancestors' rounded outlines and its
/// own rounded corners (when it clips its content) leave visible, with
/// `owner`'s scale (pixels per point); `None` when nothing is visible.
fn clip(surface: &Surface, owner: HWND, view: &NshView, rect: RECT) -> Option<(Shape, f32)> {
    let (scale, (sw, sh)) = if !owner.is_invalid() {
        let mut client = RECT::default();
        // SAFETY: plain client-rect query on the issuing owner window.
        let got = unsafe {
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(owner, &mut client).is_ok()
        };
        let scale = crate::window::dpi(owner) as f32 / 96.0;
        let size = if got {
            (
                (client.right - client.left).max(0) as u32,
                (client.bottom - client.top).max(0) as u32,
            )
        } else {
            surface.pixel_size()
        };
        (scale, size)
    } else {
        (surface.scale(), surface.pixel_size())
    };
    let mut visible = intersect(
        rect,
        RECT {
            left: 0,
            top: 0,
            right: sw as i32,
            bottom: sh as i32,
        },
    )?;
    let mut outlines = Vec::new();
    let mut parent = view.parent_view();
    while let Some(p) = parent {
        let clips = p.try_state().is_some_and(|s| s.clips());
        if clips {
            let (w, h, radii) = {
                let s = p.state();
                (s.frame.size.width.0, s.frame.size.height.0, s.radii())
            };
            if let Some((x, y, bw, bh)) = p.to_window().and_then(|m| m.bounds(0.0, 0.0, w, h)) {
                let r = RECT {
                    left: (x * scale).round() as i32,
                    top: (y * scale).round() as i32,
                    right: ((x + bw) * scale).round() as i32,
                    bottom: ((y + bh) * scale).round() as i32,
                };
                visible = intersect(visible, r)?;
                outlines.push((r, corners(radii, scale)));
            }
        }
        parent = p.parent_view();
    }
    if let Some(radii) = view.try_state().filter(|s| s.clips()).map(|s| s.radii()) {
        outlines.push((rect, corners(radii, scale)));
    }
    outlines.retain(|(_, c)| c.iter().any(|&r| r > 0));
    Some((Shape { visible, outlines }, scale))
}

/// Corner radii `[top left, top right, bottom right, bottom left]` in pixels.
fn corners(radii: nsh_core::CornerRadii, scale: f32) -> [i32; 4] {
    radii.to_array().map(|r| (r.0 * scale).round() as i32)
}

/// What part of a child window shows: a rectangle intersected with rounded
/// outlines (its own corners, its rounded clipping ancestors), all in owner
/// window pixels.
#[derive(Clone, Debug, PartialEq)]
struct Shape {
    /// The visible rectangle (client bounds and every clipping ancestor).
    visible: RECT,
    /// Rounded rectangles with `[top left, top right, bottom right, bottom
    /// left]` radii the window is also cut to; only ones with a radius.
    outlines: Vec<(RECT, [i32; 4])>,
}

impl Shape {
    /// True if nothing of `rect` is cut away, so no region is needed.
    fn covers(&self, rect: RECT) -> bool {
        self.visible == rect && self.outlines.is_empty()
    }

    /// A new GDI region of this shape, offset so `(x, y)` is its origin.
    fn region(&self, x: i32, y: i32) -> HRGN {
        let at = |r: RECT| RECT {
            left: r.left - x,
            top: r.top - y,
            right: r.right - x,
            bottom: r.bottom - y,
        };
        let v = at(self.visible);
        // SAFETY: plain GDI calls on regions created and owned here.
        unsafe {
            let region = CreateRectRgn(v.left, v.top, v.right, v.bottom);
            for &(r, radii) in &self.outlines {
                let outline = rounded(at(r), radii);
                CombineRgn(Some(region), Some(region), Some(outline), RGN_AND);
                let _ = DeleteObject(outline.into());
            }
            region
        }
    }
}

/// A new GDI region of `r` with its own radius per corner (`[top left, top
/// right, bottom right, bottom left]`, each clamped to half the box).
fn rounded(r: RECT, radii: [i32; 4]) -> HRGN {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let radii = radii.map(|c| c.clamp(0, (w.min(h) / 2).max(0)));
    // SAFETY: plain GDI calls on regions created and owned here.
    unsafe {
        if radii.iter().all(|&c| c == radii[0]) && radii[0] > 0 {
            // `CreateRoundRectRgn` leaves out the right and bottom edges.
            let d = radii[0] * 2;
            return CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, d, d);
        }
        let region = CreateRectRgn(r.left, r.top, r.right, r.bottom);
        for (i, &c) in radii.iter().enumerate() {
            if c == 0 {
                continue;
            }
            // The corner's square and the circle its curve follows.
            let (sx, sy) = match i {
                0 => (r.left, r.top),
                1 => (r.right - c, r.top),
                2 => (r.right - c, r.bottom - c),
                _ => (r.left, r.bottom - c),
            };
            let (cx, cy) = match i {
                0 => (r.left, r.top),
                1 => (r.right - 2 * c, r.top),
                2 => (r.right - 2 * c, r.bottom - 2 * c),
                _ => (r.left, r.bottom - 2 * c),
            };
            let cut = CreateRectRgn(sx, sy, sx + c, sy + c);
            let circle = CreateEllipticRgn(cx, cy, cx + 2 * c + 1, cy + 2 * c + 1);
            CombineRgn(Some(cut), Some(cut), Some(circle), RGN_DIFF);
            CombineRgn(Some(region), Some(region), Some(cut), RGN_DIFF);
            let _ = DeleteObject(cut.into());
            let _ = DeleteObject(circle.into());
        }
        region
    }
}

/// The intersection of two rectangles, `None` when empty.
fn intersect(a: RECT, b: RECT) -> Option<RECT> {
    let r = RECT {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Where a video or audio player's source is.
#[derive(Debug, PartialEq)]
#[cfg_attr(not(feature = "media"), allow(dead_code))]
pub(crate) enum Location {
    /// A URL Media Foundation opens (`https://`, `file://`, ...).
    Url(String),
    /// A file path.
    Path(std::path::PathBuf),
}

impl Location {
    /// The URL the media engine opens.
    #[cfg_attr(not(feature = "media"), allow(dead_code))]
    pub(crate) fn url(&self) -> String {
        match self {
            Location::Url(url) => url.clone(),
            Location::Path(path) => file_url(&path.to_string_lossy()),
        }
    }
}

/// Resolves `source` (`asset:/` URIs against `base`).
#[cfg_attr(not(feature = "media"), allow(dead_code))]
pub(crate) fn locate(source: &str, base: Option<&AssetBase>) -> Option<Location> {
    if source.starts_with("asset:/") {
        use nsh_core::image::loader;

        // As for images, a query or fragment belongs to the URL, not the file name.
        return match loader::resolve(source, base)? {
            loader::Location::File(path) => Some(Location::Path(path)),
            loader::Location::Url(url) => Some(Location::Url(url)),
            _ => None,
        };
    }
    if source.contains("://") {
        Some(Location::Url(source.to_owned()))
    } else if source.is_empty() {
        None
    } else {
        Some(Location::Path(source.into()))
    }
}

/// A `file:` URL for a Windows path (`C:\a b\c.mp4` →
/// `file:///C:/a%20b/c.mp4`; `\\server\share\c.mp4` →
/// `file://server/share/c.mp4`).
#[cfg_attr(not(feature = "media"), allow(dead_code))]
fn file_url(path: &str) -> String {
    let unc = path.strip_prefix(r"\\");
    let mut url = String::with_capacity(path.len() + 8);
    url.push_str(if unc.is_some() { "file://" } else { "file:///" });
    for c in unc.unwrap_or(path).chars() {
        match c {
            '\\' => url.push('/'),
            ' ' => url.push_str("%20"),
            '#' => url.push_str("%23"),
            '%' => url.push_str("%25"),
            '?' => url.push_str("%3F"),
            c => url.push(c),
        }
    }
    url
}

/// Sends a control's events to JS, when JS listens to them.
#[derive(Clone)]
#[cfg_attr(not(any(feature = "webview", feature = "media")), allow(dead_code))]
struct Emitter {
    surface: Weak<Surface>,
    id: NodeId,
}

#[cfg_attr(not(any(feature = "webview", feature = "media")), allow(dead_code))]
impl Emitter {
    fn new(surface: &Rc<Surface>, id: NodeId) -> Self {
        Emitter {
            surface: Rc::downgrade(surface),
            id,
        }
    }

    /// Whether the view has a listener for `kind`.
    fn listens(&self, kind: EventKind) -> bool {
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        surface
            .view(self.id)
            .is_some_and(|v| v.try_state().is_none_or(|s| s.events.contains(kind)))
    }

    fn emit(&self, kind: EventKind, payload: impl FnOnce() -> EventPayload) {
        let Some(surface) = self.surface.upgrade() else {
            return;
        };
        // A view whose state is being changed right now cannot be read:
        // send the event, JS ignores events it has no handler for.
        if self.listens(kind) {
            surface.event(self.id, kind, payload());
        }
    }
}

#[cfg_attr(not(any(feature = "webview", feature = "media")), allow(dead_code))]
fn error(message: String) -> EventPayload {
    EventPayload::Map(vec![("message", PayloadValue::Str(message))])
}

thread_local! {
    /// [`placeholder_format`], kept from its first use.
    static PLACEHOLDER_FORMAT: RefCell<Option<Option<IDWriteTextFormat>>> =
        const { RefCell::new(None) };
}

/// The placeholder's text format, made once per thread.
pub(crate) fn placeholder_format() -> Option<IDWriteTextFormat> {
    PLACEHOLDER_FORMAT.with_borrow_mut(|format| {
        format
            // SAFETY: plain DirectWrite calls with valid strings.
            .get_or_insert_with(|| unsafe {
                let format = gfx::dwrite()
                    .CreateTextFormat(
                        &HSTRING::from("Segoe UI"),
                        None,
                        DWRITE_FONT_WEIGHT_NORMAL,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        14.0,
                        &HSTRING::new(),
                    )
                    .ok()?;
                let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                Some(format)
            })
            .clone()
    })
}

/// Draws a centered neutral gray placeholder message inside `size`.
fn draw_placeholder(cx: &mut DrawCx<'_>, size: (f32, f32), text: &str) {
    let Some(format) = placeholder_format() else {
        return;
    };
    let text: Vec<u16> = text.encode_utf16().collect();
    cx.push_clip_rect(0.0, 0.0, size.0, size.1);
    // SAFETY: a Direct2D call between BeginDraw and EndDraw.
    unsafe {
        cx.dc.DrawText(
            &text,
            &format,
            &rect_f(8.0, 0.0, (size.0 - 16.0).max(0.0), size.1),
            cx.solid(Color::rgba(140, 140, 140, 255)),
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
    cx.pop();
}

/// A web view in a runtime built without the `webview` feature: logs a
/// one-time warning and draws a neutral placeholder. The core reports
/// `onError` (`ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`) and rejects evaluations
/// and requests via `Environment::web_views: false`.
#[cfg(not(feature = "webview"))]
struct WebUnavailable;

#[cfg(not(feature = "webview"))]
impl WebUnavailable {
    fn new() -> Rc<Self> {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            log::warn!(
                target: "js",
                "WebView is not available: this runtime was built without the feature `webview`; it shows a placeholder"
            );
        });
        Rc::new(Self)
    }
}

#[cfg(not(feature = "webview"))]
impl Hosted for WebUnavailable {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        draw_placeholder(cx, size, "WebView is not available in this build");
    }

    fn hit(&self, _x: f32, _y: f32, _size: (f32, f32)) -> bool {
        false
    }

    fn clips_to_bounds(&self) -> bool {
        true
    }
}

#[cfg(test)]
pub(crate) fn component_item_for_test(component: Box<dyn NativeComponent>) -> Rc<dyn Hosted> {
    Rc::new(tests::item(Some(component)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    /// Whether pixel `(x, y)` is inside `shape`'s region (origin at `(ox, oy)`).
    fn shows(shape: &Shape, ox: i32, oy: i32, x: i32, y: i32) -> bool {
        let region = shape.region(ox, oy);
        // SAFETY: plain GDI calls on a region owned here.
        unsafe {
            let inside = windows::Win32::Graphics::Gdi::PtInRegion(region, x, y).as_bool();
            let _ = DeleteObject(region.into());
            inside
        }
    }

    #[test]
    fn rounds_only_the_top_corners() {
        // `rounded_t(12)` on the element itself: a 100x60 window at (10, 20).
        let r = rect(10, 20, 110, 80);
        let shape = Shape {
            visible: r,
            outlines: vec![(r, [12, 12, 0, 0])],
        };
        assert!(!shape.covers(r));
        assert!(!shows(&shape, 10, 20, 0, 0));
        assert!(!shows(&shape, 10, 20, 99, 0));
        assert!(shows(&shape, 10, 20, 0, 59));
        assert!(shows(&shape, 10, 20, 99, 59));
        assert!(shows(&shape, 10, 20, 12, 0));
        assert!(shows(&shape, 10, 20, 50, 30));
    }

    #[test]
    fn follows_a_rounded_clipping_parent() {
        // A parent at (0, 0, 200, 100) with `.overflow_hidden().rounded(12)`,
        // and a square child filling it.
        let r = rect(0, 0, 200, 100);
        let shape = Shape {
            visible: r,
            outlines: vec![(r, [12; 4])],
        };
        for (x, y) in [(0, 0), (199, 0), (199, 99), (0, 99)] {
            assert!(!shows(&shape, 0, 0, x, y), "corner {x},{y}");
        }
        assert!(shows(&shape, 0, 0, 100, 50));
        assert!(shows(&shape, 0, 0, 100, 0));
        // A child inset from the parent's corners keeps its square corners.
        let child = rect(20, 20, 180, 80);
        let shape = Shape {
            visible: child,
            outlines: vec![(r, [12; 4])],
        };
        assert!(shows(&shape, 20, 20, 0, 0));
        assert!(shows(&shape, 20, 20, 159, 59));
    }

    #[test]
    fn intersects_parent_and_own_corners() {
        // Parent rounds only the bottom right; the child rounds its top left.
        let r = rect(0, 0, 100, 100);
        let shape = Shape {
            visible: r,
            outlines: vec![(r, [0, 0, 20, 0]), (r, [20, 0, 0, 0])],
        };
        assert!(!shows(&shape, 0, 0, 0, 0));
        assert!(!shows(&shape, 0, 0, 99, 99));
        assert!(shows(&shape, 0, 0, 99, 0));
        assert!(shows(&shape, 0, 0, 0, 99));
    }

    #[test]
    fn needs_no_region_when_whole_and_square() {
        let r = rect(0, 0, 10, 10);
        assert!(
            Shape {
                visible: r,
                outlines: vec![]
            }
            .covers(r)
        );
        assert!(
            !Shape {
                visible: rect(0, 0, 10, 5),
                outlines: vec![]
            }
            .covers(r)
        );
    }

    #[test]
    fn locates_sources() {
        let dir = AssetBase::Directory(r"C:\app\assets".into());
        let http = AssetBase::Http("http://10.0.0.2:8790/assets/".into());
        assert_eq!(
            locate("asset:/clips/a.mp4", Some(&dir)),
            Some(Location::Path(
                std::path::Path::new(r"C:\app\assets").join("clips/a.mp4")
            ))
        );
        assert_eq!(
            locate("asset:/a.mp4", Some(&http)),
            Some(Location::Url("http://10.0.0.2:8790/assets/a.mp4".into()))
        );
        assert_eq!(locate("asset:/a.mp4", None), None);
        assert_eq!(
            locate("https://example.com/a.mp4", None),
            Some(Location::Url("https://example.com/a.mp4".into()))
        );
        assert_eq!(
            locate(r"C:\Videos\a.mp4", None),
            Some(Location::Path(r"C:\Videos\a.mp4".into()))
        );
        assert_eq!(locate("", None), None);
    }

    #[test]
    fn media_asset_queries_and_fragments_stay_out_of_file_names() {
        let dir = AssetBase::Directory(r"C:\app\assets".into());
        let http = AssetBase::Http("http://localhost:8790/assets/".into());
        let url = |uri, base| locate(uri, Some(base)).unwrap().url();
        assert_eq!(
            url("asset:/clips/intro.mp4?v=2", &dir),
            "file:///C:/app/assets/clips/intro.mp4"
        );
        assert_eq!(
            url("asset:/tap.wav#start", &dir),
            "file:///C:/app/assets/tap.wav"
        );
        assert_eq!(
            url("asset:/clips/intro.mp4?v=2#start", &http),
            "http://localhost:8790/assets/clips/intro.mp4?v=2#start"
        );
        // A raw Windows path can contain a literal '#'.
        assert_eq!(
            url(r"C:\clips\intro#2.mp4", &dir),
            "file:///C:/clips/intro%232.mp4"
        );
    }

    #[test]
    fn makes_file_urls() {
        assert_eq!(
            file_url(r"C:\My Videos\a#1.mp4"),
            "file:///C:/My%20Videos/a%231.mp4"
        );
        assert_eq!(file_url(r"\\nas\share\a.mp4"), "file://nas/share/a.mp4");
        assert_eq!(
            Location::Path(r"C:\app\assets\clips/a.mp4".into()).url(),
            "file:///C:/app/assets/clips/a.mp4"
        );
    }

    #[test]
    fn intersects_rects() {
        let r = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        assert_eq!(
            intersect(r(0, 0, 10, 10), r(5, 5, 20, 20)),
            Some(r(5, 5, 10, 10))
        );
        assert_eq!(intersect(r(0, 0, 10, 10), r(10, 0, 20, 10)), None);
    }

    #[test]
    fn registers_components() {
        let components = Components::default();
        let factory: ComponentFactory = Rc::new(|_| unreachable!("not made in this test"));
        // Clones share the registry.
        components.clone().register("com.example.map", factory);
        assert!(components.factory(&"com.example.map".into()).is_some());
        assert!(components.factory(&"com.example.none".into()).is_none());
        assert_eq!(format!("{components:?}"), r#"{"com.example.map"}"#);
    }

    #[test]
    fn wheel_counts_notches() {
        use crate::input::{Modifiers, WheelEvent};
        // A notch up with three lines of 16 points to a notch, Ctrl held.
        let event = WheelEvent {
            x: 300.0,
            y: 200.0,
            dx: 0.0,
            dy: -48.0,
            precise: false,
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
            time: 0.0,
        };
        let wheel = Wheel::new(12.0, 34.0, &event, 48.0, 48.0);
        assert_eq!((wheel.x, wheel.y), (12.0, 34.0));
        assert_eq!((wheel.dx, wheel.dy), (0.0, -48.0));
        assert_eq!((wheel.notches_x, wheel.notches_y), (0.0, -1.0));
        assert!(wheel.ctrl && !wheel.shift && !wheel.alt && !wheel.precise);
        // A touchpad's fraction of a notch, sideways.
        let event = WheelEvent {
            dx: 12.0,
            dy: 0.0,
            precise: true,
            modifiers: Modifiers::default(),
            ..event
        };
        let wheel = Wheel::new(0.0, 0.0, &event, 48.0, 48.0);
        assert_eq!((wheel.notches_x, wheel.notches_y), (0.25, 0.0));
        assert!(wheel.precise && !wheel.ctrl);
        // Distinct horizontal (`SPI_GETWHEELSCROLLCHARS`) and vertical
        // (`SPI_GETWHEELSCROLLLINES`) notch sizes round-trip independently.
        let event = WheelEvent {
            dx: 32.0,
            dy: -80.0,
            precise: false,
            modifiers: Modifiers::default(),
            ..event
        };
        let wheel = Wheel::new(0.0, 0.0, &event, 32.0, 80.0);
        assert_eq!((wheel.notches_x, wheel.notches_y), (1.0, -1.0));
    }

    #[test]
    fn hosted_wheel_round_trips_distinct_horizontal_and_vertical_notches() {
        use crate::input::{Modifiers, WheelEvent};

        struct ResetWheelSettings;
        impl Drop for ResetWheelSettings {
            fn drop(&mut self) {
                crate::window::clear_wheel_settings();
            }
        }

        #[derive(Default)]
        struct Recorder(Rc<RefCell<Vec<Wheel>>>);

        impl NativeComponent for Recorder {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}

            fn wheel(&mut self, event: &Wheel) -> bool {
                self.0.borrow_mut().push(*event);
                true
            }
        }

        let _reset = ResetWheelSettings;
        crate::window::set_wheel_settings_for_test(Some(5.0), Some(2.0));

        let recorder = Recorder::default();
        let seen = recorder.0.clone();
        let component = item(Some(Box::new(recorder)));

        let vertical = WheelEvent {
            x: 10.0,
            y: 20.0,
            dx: 0.0,
            dy: -80.0,
            precise: false,
            modifiers: Modifiers::default(),
            time: 0.0,
        };
        let horizontal = WheelEvent {
            dx: 32.0,
            dy: 0.0,
            ..vertical
        };

        assert!(Hosted::wheel(&component, 10.0, 20.0, &vertical));
        assert!(Hosted::wheel(&component, 10.0, 20.0, &horizontal));

        let events = seen.borrow();
        assert_eq!(events.len(), 2);
        assert_eq!((events[0].notches_x, events[0].notches_y), (0.0, -1.0));
        assert_eq!((events[1].notches_x, events[1].notches_y), (1.0, 0.0));
    }

    #[test]
    fn window_placement_reports_the_applied_clip_and_hides_once() {
        #[derive(Default)]
        struct Observer(Rc<RefCell<Vec<Option<WindowPlacement>>>>);
        impl NativeComponent for Observer {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
            fn window_placed(&mut self, at: Option<WindowPlacement>) {
                self.0.borrow_mut().push(at);
            }
        }
        let observer = Observer::default();
        let seen = observer.0.clone();
        let item = item(Some(Box::new(observer)));
        let at = WindowPlacement {
            bounds: RECT {
                right: 800,
                bottom: 600,
                ..Default::default()
            },
            visible: RECT {
                right: 800,
                bottom: 300,
                ..Default::default()
            },
            scale: 1.5,
            ..Default::default()
        };
        item.placement.last.replace(Some((
            at.bounds,
            Shape {
                visible: at.visible,
                outlines: Vec::new(),
            },
            at.scale,
        )));
        item.notify_placement();
        item.hide_placement();
        item.hide_placement();
        assert_eq!(*seen.borrow(), [Some(at), None]);
    }

    /// A drawn component that takes the pointer in a rectangle, records the
    /// events and shows a crosshair there.
    struct Target(Rc<RefCell<Vec<Pointer>>>);

    impl NativeComponent for Target {
        fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}

        fn hit(&self, x: f32, y: f32, _size: (f32, f32)) -> bool {
            (10.0..20.0).contains(&x) && (10.0..20.0).contains(&y)
        }

        fn pointer(&mut self, event: &Pointer) -> bool {
            self.0.borrow_mut().push(*event);
            event.kind != PointerKind::Down || event.x < 15.0
        }

        fn cursor(&self, _x: f32, _y: f32) -> Option<Cursor> {
            Some(Cursor::Crosshair)
        }
    }

    pub(super) fn item(component: Option<Box<dyn NativeComponent>>) -> ComponentItem {
        ComponentItem {
            surface: Weak::new(),
            id: 1,
            view: NshView::new(1, nsh_core::ViewKind::Native).downgrade(),
            component: RefCell::new(component),
            window: Cell::new(None),
            focus_watch: Cell::new(None),
            parent: Cell::new(None),
            placement: Placement::default(),
            composes: Cell::new(false),
            closed: Cell::new(false),
            fallback_owners: RefCell::new(Vec::new()),
            last_visual_origin: RefCell::new(None),
            composed: RefCell::new(None),
            embedded: RefCell::default(),
            portal: RefCell::default(),
            embed_retries: Cell::new(0),
        }
    }

    /// A live composed-component item for `view` on `surface`.
    fn live_item(
        surface: &Rc<Surface>,
        view: &NshView,
        component: Box<dyn NativeComponent>,
    ) -> Rc<ComponentItem> {
        let item = ComponentItem::new(surface, view.id(), view);
        *item.component.borrow_mut() = Some(component);
        item.composes.set(true);
        item
    }

    fn event(kind: crate::input::PointerKind, x: f32) -> crate::view::ItemPointer {
        crate::view::ItemPointer {
            kind,
            x,
            y: 12.0,
            clicks: 2,
            modifiers: crate::input::Modifiers {
                shift: true,
                ..Default::default()
            },
            button: 0,
            pointer: 1,
            touch: false,
            pen: false,
        }
    }

    #[test]
    fn components_take_the_pointer_where_they_hit() {
        use crate::input::{Cursor as Shown, PointerKind as K};
        let events = Rc::new(RefCell::new(Vec::new()));
        let it = item(Some(Box::new(Target(events.clone()))));
        assert!(it.hit(12.0, 12.0, (100.0, 100.0)));
        assert!(!it.hit(50.0, 12.0, (100.0, 100.0)));
        assert_eq!(it.cursor(12.0, 12.0), Some(Shown::Crosshair));
        // A press it takes, a move out of its bounds, the release.
        assert!(it.pointer(&event(K::Down, 12.0)));
        assert!(it.pointer(&event(K::Move, 150.0)));
        assert!(it.pointer(&event(K::Up, 150.0)));
        // A press it declines goes below.
        assert!(!it.pointer(&event(K::Down, 18.0)));
        assert!(it.pointer(&event(K::Leave, 18.0)));
        let got = events.borrow();
        let kinds: Vec<_> = got.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                PointerKind::Down,
                PointerKind::Move,
                PointerKind::Up,
                PointerKind::Down,
                PointerKind::Leave
            ]
        );
        assert_eq!((got[1].x, got[1].y, got[1].clicks), (150.0, 12.0, 2));
        assert!(got[0].shift && !got[0].ctrl && !got[0].alt);
    }

    #[test]
    fn components_can_take_middle_drags_and_distinguish_cancel() {
        use crate::{
            geom::rect,
            input::{Modifiers, PointerEvent, PointerKind as K, pointer},
        };
        struct Viewport(Rc<RefCell<Vec<Pointer>>>);
        impl NativeComponent for Viewport {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
            fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
                (0.0..size.0).contains(&x) && (0.0..size.1).contains(&y)
            }
            fn pointer(&mut self, event: &Pointer) -> bool {
                self.0.borrow_mut().push(*event);
                event.button != Some(nsh_core::MouseButton::Right)
            }
        }
        let surface = Surface::new(Default::default());
        surface.root.state_mut().frame = rect(0.0, 0.0, 300.0, 300.0);
        let view = NshView::new(2, nsh_core::ViewKind::Native);
        view.state_mut().frame = rect(0.0, 0.0, 100.0, 100.0);
        view.insert_before(&surface.root, None);
        let heard = Rc::new(RefCell::new(Vec::new()));
        let viewport: Rc<dyn Hosted> = Rc::new(item(Some(Box::new(Viewport(heard.clone())))));
        view.set_native(&viewport, rect(0.0, 0.0, 100.0, 100.0));
        assert!(!crate::input::raw_at(&surface, 12.0, 12.0));
        assert!(!crate::input::raw_at(&surface, 150.0, 12.0));
        let send = |kind, x, button, buttons| {
            pointer(
                &surface,
                PointerEvent {
                    kind,
                    x,
                    y: 12.0,
                    button,
                    buttons,
                    pointer: 1,
                    touch: false,
                    pen: false,
                    time: 0.0,
                    clicks: 1,
                    modifiers: Modifiers::default(),
                },
            );
        };
        for (end, expected) in [(K::Up, PointerKind::Up), (K::Cancel, PointerKind::Cancel)] {
            heard.borrow_mut().clear();
            send(K::Down, 12.0, 2, 4);
            send(K::Move, 150.0, 2, 4);
            send(end, 150.0, 2, 0);
            let got = heard.borrow();
            assert_eq!(got[0].button, Some(nsh_core::MouseButton::Middle));
            assert_eq!((got[1].kind, got[1].x), (PointerKind::Move, 150.0));
            assert_eq!(got[2].kind, expected);
            drop(got);
            let count = heard.borrow().len();
            send(K::Move, 160.0, 2, 0);
            assert_eq!(heard.borrow().len(), count);
        }
        // Declining a right press leaves subsequent moves uncaptured.
        heard.borrow_mut().clear();
        send(K::Down, 12.0, 1, 2);
        send(K::Move, 160.0, 1, 2);
        assert_eq!(heard.borrow().len(), 1);
        send(K::Up, 160.0, 1, 0);
        let mut middle = event(K::Down, 12.0);
        middle.button = 2;
        for kind in [K::Down, K::Up] {
            middle.kind = kind;
            assert_eq!(
                Pointer::new(&middle).button,
                Some(nsh_core::MouseButton::Middle)
            );
        }
        for kind in [K::Move, K::Cancel, K::Leave] {
            middle.kind = kind;
            assert_eq!(Pointer::new(&middle).button, None);
        }
        middle.kind = K::Down;
        middle.touch = true;
        assert_eq!(Pointer::new(&middle).button, None);
    }

    #[test]
    fn components_take_no_pointer_by_default() {
        struct Plain;
        impl NativeComponent for Plain {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
        }
        let it = item(Some(Box::new(Plain)));
        assert!(!it.hit(12.0, 12.0, (100.0, 100.0)));
        assert_eq!(it.cursor(12.0, 12.0), None);
        assert!(!it.pointer(&event(crate::input::PointerKind::Down, 12.0)));
        // Not made yet, or taken out while its own code runs.
        let empty = item(None);
        assert!(!empty.hit(12.0, 12.0, (100.0, 100.0)));
        let busy = item(Some(Box::new(Plain)));
        let _running = busy.component.borrow_mut();
        assert!(!busy.hit(12.0, 12.0, (100.0, 100.0)));
        assert!(!busy.pointer(&event(crate::input::PointerKind::Down, 12.0)));
    }

    #[test]
    fn components_hear_the_keyboard_focus() {
        struct Plain;
        impl NativeComponent for Plain {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
        }
        /// Takes the focus and records what it heard.
        struct Field(Rc<RefCell<Vec<Option<FocusDirection>>>>);
        impl NativeComponent for Field {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
            fn focus(&mut self, direction: FocusDirection) -> bool {
                self.0.borrow_mut().push(Some(direction));
                true
            }
            fn blur(&mut self) {
                self.0.borrow_mut().push(None);
            }
        }
        // By default a component declines it.
        assert!(!item(Some(Box::new(Plain))).focus(FocusDirection::Forward));
        item(Some(Box::new(Plain))).blur();
        let heard = Rc::new(RefCell::new(Vec::new()));
        let it = item(Some(Box::new(Field(heard.clone()))));
        assert!(it.focus(FocusDirection::Backward));
        it.blur();
        assert_eq!(*heard.borrow(), [Some(FocusDirection::Backward), None]);
        // Not while its own code runs.
        let _running = it.component.borrow_mut();
        assert!(!it.focus(FocusDirection::Forward));
    }

    #[test]
    fn cached_foreign_visual_rejected_after_origin_window_closes() {
        struct OnceVisual {
            cached: Option<IDCompositionVisual2>,
            return_none_once: bool,
            draws: Rc<Cell<u32>>,
        }
        impl NativeComponent for OnceVisual {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
            fn composed(&self) -> bool {
                true
            }
            fn visual(
                &mut self,
                device: &windows::Win32::Graphics::DirectComposition::IDCompositionDesktopDevice,
            ) -> Option<IDCompositionVisual2> {
                if self.cached.is_none() {
                    // SAFETY: plain DirectComposition visual creation on a live device.
                    self.cached = unsafe { device.CreateVisual().ok() };
                    return self.cached.clone();
                }
                if self.return_none_once {
                    self.return_none_once = false;
                    return None;
                }
                self.cached.clone()
            }
            fn draw(
                &self,
                _dc: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
                _size: (f32, f32),
            ) {
                self.draws.set(self.draws.get() + 1);
            }
        }

        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let app_a = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (120, 80),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let app_b = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (120, 80),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let app_c = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (120, 80),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let hwnd_a = app_a.hwnd();
        let hwnd_b = app_b.hwnd();
        let hwnd_c = app_c.hwnd();
        let view = NshView::new(42, nsh_core::ViewKind::Native);
        view.state_mut().frame = nsh_core::geometry::Bounds {
            origin: nsh_core::geometry::Point {
                x: nsh_core::Points(0.0),
                y: nsh_core::Points(0.0),
            },
            size: nsh_core::geometry::Size {
                width: nsh_core::Points(80.0),
                height: nsh_core::Points(40.0),
            },
        };
        view.insert_before(&app_a.surface().root, None);

        let draws = Rc::new(Cell::new(0));
        let comp = live_item(
            app_c.surface(),
            &view,
            Box::new(OnceVisual {
                cached: None,
                return_none_once: true,
                draws: draws.clone(),
            }),
        );
        view.state_mut().natives.push(crate::view::Native {
            item: comp.clone(),
            rect: nsh_core::geometry::Bounds {
                origin: nsh_core::geometry::Point {
                    x: nsh_core::Points(0.0),
                    y: nsh_core::Points(0.0),
                },
                size: nsh_core::geometry::Size {
                    width: nsh_core::Points(80.0),
                    height: nsh_core::Points(40.0),
                },
            },
        });
        app_a
            .surface()
            .native
            .hosts
            .borrow_mut()
            .insert(42, Host::Component(comp.clone()));

        // 1. Bind on window A -> creates and caches VA.
        assert!(comp.bind(app_a.surface(), hwnd_a));
        assert!(comp.composed_in(hwnd_a));

        // 2. Move to window B -> visual(B) returns None without discarding VA;
        //    must clear A's live binding while preserving VA's origin record.
        view.insert_before(&app_b.surface().root, None);
        assert!(!comp.bind(app_b.surface(), hwnd_b));
        assert!(comp.composed.borrow().is_none());
        assert!(!comp.composed_in(hwnd_b));

        // 3. Close and destroy window A, then move the view to window C where
        //    visual(C) returns the cached VA from closed window A.
        window_closing(app_a.surface(), hwnd_a);
        let _held = app_a.surface().native.hosts.borrow_mut().remove(&42);
        // SAFETY: destroying the test's own window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd_a) };
        drop(app_a);

        app_c.surface().resized((120, 80), 1.0);
        view.insert_before(&app_c.surface().root, None);
        // Binding on C must reject cached VA from closed window A even after B
        // returned None, switching C to software fallback.
        assert!(
            !comp.bind(app_c.surface(), hwnd_c),
            "binding C must reject cached VA from closed window A even after B returned None"
        );
        assert!(
            !comp.composed_in(hwnd_c),
            "window C must fall back to software draw() after foreign visual rejection"
        );
        let target = crate::render::target_bitmap(&gfx.dc, (120, 80), 1.0).unwrap();
        let _drawn =
            crate::render::draw_into(app_c.surface(), &gfx, &target, 1.0, false, None, None, None)
                .unwrap();
        assert_eq!(
            draws.get(),
            1,
            "software fallback draw() must actually execute on window C"
        );

        comp.close();
        // SAFETY: destroying the test's own windows.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd_b) };
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd_c) };
    }

    #[test]
    fn a_nested_child_press_reaches_the_owning_component_once() {
        use windows::{
            Win32::{
                Foundation::{LPARAM, WPARAM},
                UI::WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, SendMessageW, WINDOW_EX_STYLE, WM_CREATE,
                    WM_LBUTTONDOWN, WM_PARENTNOTIFY, WM_XBUTTONDOWN, WS_CHILD, WS_VISIBLE,
                },
            },
            core::w,
        };

        let app = crate::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let owner = crate::app_window::tests::open_test_window(surface, 7, None);
        crate::window::fit_content(owner, (200, 120));
        let child = |parent, x| {
            // SAFETY: temporary children of the test's own windows.
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE,
                    x,
                    0,
                    40,
                    40,
                    Some(parent),
                    None,
                    None,
                    None,
                )
                .unwrap()
            }
        };
        let container = child(owner, 10);
        let _renderer = child(container, 0);
        let _unregistered = child(owner, 60);
        let view = NshView::new(42, nsh_core::ViewKind::Native);
        view.insert_before(&crate::app_window::root_view(surface, 7).unwrap(), None);
        create(surface, &view);
        let item = component_item(surface, 42).unwrap();
        item.window.set(Some(container));
        item.parent.set(Some(owner));
        let press = |hwnd, event: u32, x: isize| {
            // SAFETY: synchronous notification to this test's own window.
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_PARENTNOTIFY,
                    Some(WPARAM(event as usize)),
                    Some(LPARAM((20 << 16) | x)),
                );
            }
        };
        let take = || crate::input::NATIVE_PRESSES.with_borrow_mut(std::mem::take);
        let scale = crate::window::dpi(owner) as f32 / 96.0;
        press(owner, WM_LBUTTONDOWN, 30);
        assert_eq!(take(), [(42, 30.0 / scale, 20.0 / scale)]);
        press(owner, WM_XBUTTONDOWN | (1 << 16), 25);
        assert_eq!(take(), [(42, 25.0 / scale, 20.0 / scale)]);
        press(owner, WM_CREATE, 30);
        press(owner, WM_LBUTTONDOWN, 70);
        press(app.hwnd(), WM_LBUTTONDOWN, 30);
        view.unparent();
        view.insert_before(&surface.root, None);
        press(owner, WM_LBUTTONDOWN, 30);
        deleted(surface, &view);
        press(owner, WM_LBUTTONDOWN, 30);
        assert!(take().is_empty());
        crate::app_window::close_all(surface);
        // SAFETY: destroy this test's own host.
        unsafe { DestroyWindow(app.hwnd()).unwrap() };
    }

    #[test]
    fn take_keyboard_targets_the_owning_app_window() {
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

        use crate::window::test_child;

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        let hwnd7 = crate::app_window::tests::open_test_window(surface, 7, None);
        let hwnd8 = crate::app_window::tests::open_test_window(surface, 8, None);
        let host_child = test_child(surface.hwnd());
        let child7 = test_child(hwnd7);
        let grandchild7 = test_child(child7);
        let child8 = test_child(hwnd8);

        for (window, focus, expected) in [
            (7, child7, hwnd7),
            (7, grandchild7, hwnd7),
            (7, hwnd7, hwnd7),
            (7, child8, child8),
            (7, host_child, host_child),
            (nsh_core::ROOT_ID, host_child, surface.hwnd()),
            (nsh_core::ROOT_ID, child7, child7),
            (999, child7, child7),
            (999, host_child, host_child),
        ] {
            // SAFETY: all windows belong to this test thread.
            unsafe {
                let _ = SetFocus(Some(focus));
                assert_eq!(GetFocus(), focus);
                take_keyboard(surface, window);
                assert_eq!(GetFocus(), expected, "window {window}, focus {focus:?}");
            }
        }

        // SAFETY: destroying the test's temporary child windows.
        unsafe {
            let _ = DestroyWindow(grandchild7);
            let _ = DestroyWindow(child7);
            let _ = DestroyWindow(child8);
            let _ = DestroyWindow(host_child);
        }
        crate::app_window::close_all(surface);
        // SAFETY: destroying the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn compose_at_in_none_takes_component_out_and_handles_reentrant_close() {
        struct ReentrantPlaced {
            item: Rc<RefCell<Option<Weak<ComponentItem>>>>,
            close_on_placed: Rc<Cell<bool>>,
            saw_unborrowed: Rc<Cell<bool>>,
            dropped: Rc<Cell<bool>>,
        }

        impl NativeComponent for ReentrantPlaced {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}

            fn placed(&mut self, at: Option<crate::Placement>) {
                assert!(at.is_none());
                let item = self
                    .item
                    .borrow()
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .expect("live item");
                let slot = item
                    .component
                    .try_borrow_mut()
                    .expect("component must not be borrowed during placed()");
                assert!(slot.is_none());
                drop(slot);
                self.saw_unborrowed.set(true);
                assert!(!item.hit(0.0, 0.0, (10.0, 10.0)));
                assert_eq!(item.cursor(0.0, 0.0), None);
                assert!(!item.focus(FocusDirection::Forward));
                item.blur();
                assert!(!item.compose_at_in(HWND::default(), None, &[]));
                if self.close_on_placed.get() {
                    item.close();
                }
            }
        }

        impl Drop for ReentrantPlaced {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }

        let slot = Rc::new(RefCell::new(None));
        let close_on_placed = Rc::new(Cell::new(false));
        let saw_unborrowed = Rc::new(Cell::new(false));
        let dropped = Rc::new(Cell::new(false));
        let it = Rc::new(item(Some(Box::new(ReentrantPlaced {
            item: slot.clone(),
            close_on_placed: close_on_placed.clone(),
            saw_unborrowed: saw_unborrowed.clone(),
            dropped: dropped.clone(),
        }))));
        *slot.borrow_mut() = Some(Rc::downgrade(&it));

        assert!(!it.compose_at_in(HWND::default(), None, &[]));
        assert!(saw_unborrowed.get());
        assert!(it.component.borrow().is_some());
        assert!(!dropped.get());

        close_on_placed.set(true);
        assert!(!it.compose_at_in(HWND::default(), None, &[]));
        assert!(it.component.borrow().is_none());
        assert!(dropped.get());
    }

    #[test]
    fn compose_at_in_some_takes_component_out_and_handles_reentrant_close() {
        use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
        use windows_numerics::Matrix3x2;

        struct ReentrantComposed {
            item: Rc<RefCell<Option<Weak<ComponentItem>>>>,
            owner: HWND,
            close_on_placed: Rc<Cell<bool>>,
            saw_unborrowed: Rc<Cell<bool>>,
            dropped: Rc<Cell<bool>>,
        }

        impl NativeComponent for ReentrantComposed {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}

            fn composed(&self) -> bool {
                true
            }

            fn visual(
                &mut self,
                device: &IDCompositionDesktopDevice,
            ) -> Option<IDCompositionVisual2> {
                // SAFETY: plain DirectComposition visual creation on a live device.
                unsafe { device.CreateVisual().ok() }
            }

            fn placed(&mut self, at: Option<crate::Placement>) {
                assert!(at.is_some());
                let item = self
                    .item
                    .borrow()
                    .as_ref()
                    .and_then(Weak::upgrade)
                    .expect("live item");
                let slot = item
                    .component
                    .try_borrow_mut()
                    .expect("component must not be borrowed during placed()");
                assert!(slot.is_none());
                drop(slot);
                self.saw_unborrowed.set(true);
                assert!(!item.hit(0.0, 0.0, (10.0, 10.0)));
                assert_eq!(item.cursor(0.0, 0.0), None);
                assert!(!item.focus(FocusDirection::Forward));
                item.blur();
                assert!(!item.compose_at_in(self.owner, None, &[]));
                if self.close_on_placed.get() {
                    item.close();
                }
            }
        }

        impl Drop for ReentrantComposed {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }

        if crate::gfx::get().is_err() {
            return;
        }
        let app = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (120, 80),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let hwnd = app.hwnd();
        let view = NshView::new(42, nsh_core::ViewKind::Native);
        view.state_mut().frame = crate::geom::rect(0.0, 0.0, 80.0, 40.0);
        view.insert_before(&app.surface().root, None);

        let slot = Rc::new(RefCell::new(None));
        let close_on_placed = Rc::new(Cell::new(false));
        let saw_unborrowed = Rc::new(Cell::new(false));
        let dropped = Rc::new(Cell::new(false));
        let comp = live_item(
            app.surface(),
            &view,
            Box::new(ReentrantComposed {
                item: slot.clone(),
                owner: hwnd,
                close_on_placed: close_on_placed.clone(),
                saw_unborrowed: saw_unborrowed.clone(),
                dropped: dropped.clone(),
            }),
        );
        *slot.borrow_mut() = Some(Rc::downgrade(&comp));

        let at = crate::compose::Placement {
            matrix: Matrix3x2::translation(0.0, 0.0),
            size: (80, 40),
            clip: D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: 80.0,
                bottom: 40.0,
            },
            radii: [0.0; 4],
            continuous: false,
            alpha: 1.0,
        };

        assert!(comp.compose_at_in(hwnd, Some(&at), &[]));
        assert!(saw_unborrowed.get());
        assert!(comp.component.borrow().is_some());
        assert!(!dropped.get());

        close_on_placed.set(true);
        assert!(!comp.compose_at_in(hwnd, Some(&at), &[]));
        assert!(comp.component.borrow().is_none());
        assert!(dropped.get());

        // SAFETY: destroying the test app host window.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
    }

    #[test]
    fn deleting_a_focused_native_component_blurs_it_and_returns_child_focus() {
        use nsh_core::{MountItem, ROOT_ID, ViewKind, ViewProps};
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_CHILD,
            },
            core::w,
        };

        struct Recorded {
            log: Rc<RefCell<Vec<&'static str>>>,
            container: Option<HWND>,
            editor: Option<HWND>,
            expected_focus_on_drop: Option<HWND>,
        }

        impl NativeComponent for Recorded {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}

            fn window(&self) -> Option<HWND> {
                self.container
            }

            fn focus(&mut self, _: FocusDirection) -> bool {
                self.log.borrow_mut().push("focus");
                if let Some(editor) = self.editor {
                    // SAFETY: focusing the test's own child window on this thread.
                    unsafe {
                        let _ = SetFocus(Some(editor));
                    }
                }
                true
            }

            fn blur(&mut self) {
                self.log.borrow_mut().push("blur");
            }
        }

        impl Drop for Recorded {
            fn drop(&mut self) {
                if let Some(expected) = self.expected_focus_on_drop {
                    // SAFETY: plain focus query on this thread before destroying the child.
                    assert_eq!(unsafe { GetFocus() }, expected);
                }
                if let Some(container) = self.container {
                    // SAFETY: destroying the test's own child window.
                    let _ = unsafe { DestroyWindow(container) };
                }
                self.log.borrow_mut().push("drop");
            }
        }

        let apply = |surface: &Rc<Surface>, items: &[MountItem]| {
            for item in items {
                surface.mounter.borrow_mut().apply(surface, item);
            }
        };

        let make_native =
            |surface: &Rc<Surface>, parent: NodeId, id: NodeId, component: Recorded| -> NshView {
                let props = ViewProps {
                    focusable: Some(true),
                    ..ViewProps::default()
                };
                apply(
                    surface,
                    &[
                        MountItem::Create {
                            id,
                            kind: ViewKind::Native,
                        },
                        MountItem::Insert {
                            parent,
                            child: id,
                            before: None,
                        },
                        MountItem::Frame {
                            id,
                            frame: crate::geom::rect(0.0, 0.0, 100.0, 40.0),
                        },
                        MountItem::ViewProps {
                            id,
                            props: Box::new(props),
                        },
                    ],
                );
                let view = surface.view(id).expect("mounted native view");
                let item = component_item(surface, id).expect("component host");
                if let Some(hwnd) = component.window() {
                    item.window.set(Some(hwnd));
                    item.parent.set(Some(surface.hwnd()));
                }
                *item.component.borrow_mut() = Some(Box::new(component));
                view
            };

        let app = crate::app::AppView::new(None, Default::default()).unwrap();
        let surface = app.surface();
        surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 400.0);

        // 1. Direct Delete of a focused custom-drawn component blurs it before drop.
        let log1 = Rc::new(RefCell::new(Vec::new()));
        let v2 = make_native(
            surface,
            ROOT_ID,
            2,
            Recorded {
                log: log1.clone(),
                container: None,
                editor: None,
                expected_focus_on_drop: None,
            },
        );
        assert!(crate::keyboard::focus_control(surface, &v2));
        apply(surface, &[MountItem::Delete { id: 2 }]);
        assert_eq!(*log1.borrow(), ["focus", "blur", "drop"]);
        assert!(crate::keyboard::focused_in(surface, ROOT_ID).is_none());

        // 2. Deleting an unfocused component does not call blur().
        let log2 = Rc::new(RefCell::new(Vec::new()));
        let _v3 = make_native(
            surface,
            ROOT_ID,
            3,
            Recorded {
                log: log2.clone(),
                container: None,
                editor: None,
                expected_focus_on_drop: None,
            },
        );
        apply(surface, &[MountItem::Delete { id: 3 }]);
        assert_eq!(*log2.borrow(), ["drop"]);

        // 3. Deleting an ancestor before its focused child component blurs once.
        let log3 = Rc::new(RefCell::new(Vec::new()));
        apply(
            surface,
            &[
                MountItem::Create {
                    id: 4,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 4,
                    before: None,
                },
                MountItem::Frame {
                    id: 4,
                    frame: crate::geom::rect(0.0, 0.0, 200.0, 100.0),
                },
            ],
        );
        let v5 = make_native(
            surface,
            4,
            5,
            Recorded {
                log: log3.clone(),
                container: None,
                editor: None,
                expected_focus_on_drop: None,
            },
        );
        assert!(crate::keyboard::focus_control(surface, &v5));
        apply(
            surface,
            &[MountItem::Delete { id: 4 }, MountItem::Delete { id: 5 }],
        );
        assert_eq!(*log3.borrow(), ["focus", "blur", "drop"]);
        assert!(crate::keyboard::focused_in(surface, ROOT_ID).is_none());

        // 4. Deleting a focused child-HWND component blurs it and returns Win32
        //    focus to the parent window before hiding and destroying the child.
        let make_child = |parent: HWND| {
            // SAFETY: temporary child window owned by `parent` on this thread.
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
        let container = make_child(app.hwnd());
        let editor = make_child(container);
        let log4 = Rc::new(RefCell::new(Vec::new()));
        let v6 = make_native(
            surface,
            ROOT_ID,
            6,
            Recorded {
                log: log4.clone(),
                container: Some(container),
                editor: Some(editor),
                expected_focus_on_drop: Some(app.hwnd()),
            },
        );
        assert!(crate::keyboard::focus_control(surface, &v6));
        // SAFETY: plain focus query on this thread.
        assert_eq!(unsafe { GetFocus() }, editor);
        apply(surface, &[MountItem::Delete { id: 6 }]);
        assert_eq!(*log4.borrow(), ["focus", "blur", "drop"]);
        assert!(crate::keyboard::focused_in(surface, ROOT_ID).is_none());
        // SAFETY: plain focus query on this thread.
        assert_eq!(unsafe { GetFocus() }, app.hwnd());

        // 5. Surface shutdown (`native.clear()`) blurs a focused component.
        let log5 = Rc::new(RefCell::new(Vec::new()));
        let v7 = make_native(
            surface,
            ROOT_ID,
            7,
            Recorded {
                log: log5.clone(),
                container: None,
                editor: None,
                expected_focus_on_drop: None,
            },
        );
        assert!(crate::keyboard::focus_control(surface, &v7));
        surface.native.clear();
        assert_eq!(*log5.borrow(), ["focus", "blur", "drop"]);
        assert!(crate::keyboard::focused_in(surface, ROOT_ID).is_none());

        // SAFETY: destroying the test app host window.
        let _ = unsafe { DestroyWindow(app.hwnd()) };
    }

    #[test]
    fn component_clips_to_bounds_and_redraws_in_its_own_window() {
        struct Plain;
        impl NativeComponent for Plain {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
        }

        struct Composed;
        impl NativeComponent for Composed {
            fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
            fn composed(&self) -> bool {
                true
            }
        }

        // Plain Direct2D components clip to bounds; composed visuals and child
        // HWNDs do not so culling never skips their placement updates.
        let plain = item(Some(Box::new(Plain)));
        assert!(plain.clips_to_bounds());

        let composed_component = Composed;
        let composed = item(Some(Box::new(composed_component)));
        composed.composes.set(Composed.composed());
        assert!(!composed.clips_to_bounds());

        let windowed = item(Some(Box::new(Plain)));
        windowed.window.set(Some(HWND(1 as _)));
        assert!(!windowed.clips_to_bounds());

        // `redraw_view` on a component inside a secondary `<Window>` root
        // damages only that view's area in its hosting window and leaves the
        // main window clean.
        let surface = Surface::new(Default::default());
        surface.resized((400, 300), 1.0);
        surface.apply(&nsh_core::MountBatch {
            items: vec![
                nsh_core::MountItem::Create {
                    id: 10,
                    kind: nsh_core::ViewKind::Modal,
                },
                nsh_core::MountItem::Create {
                    id: 20,
                    kind: nsh_core::ViewKind::Native,
                },
                nsh_core::MountItem::Insert {
                    parent: 10,
                    child: 20,
                    before: None,
                },
                nsh_core::MountItem::Frame {
                    id: 10,
                    frame: crate::geom::rect(0.0, 0.0, 300.0, 200.0),
                },
                nsh_core::MountItem::Frame {
                    id: 20,
                    frame: crate::geom::rect(15.0, 25.0, 80.0, 40.0),
                },
            ],
        });
        let win_root = surface.view(10).expect("secondary window root");
        let secondary_damage = Rc::new(crate::surface::Damage::new_full(10));
        {
            let d = secondary_damage.clone();
            win_root.set_invalidate(Rc::new(move |target| match target {
                crate::view::InvalidateTarget::All => d.whole(),
                crate::view::InvalidateTarget::View(v) => d.view(v),
                crate::view::InvalidateTarget::ViewRect(v, r) => d.view_rect(v, r),
                crate::view::InvalidateTarget::DetachedRect(r) => d.invalidate_detached_rect(r),
            }));
        }
        let _ = surface.take_damage();
        let _ = secondary_damage.take_for(&win_root);
        let sentinel = crate::view::WindowRect {
            left: 1.0,
            top: 2.0,
            right: 3.0,
            bottom: 4.0,
        };
        let whole_before = surface.whole_change();

        // Plain component in the secondary window damages only its area there
        // and leaves the main window's damage untouched.
        surface.invalidate_area(sentinel);
        redraw_view(&surface, 20);
        assert_eq!(surface.whole_change(), whole_before);
        assert_eq!(
            surface.take_damage(),
            Some(vec![sentinel]),
            "main window must stay clean when a secondary-window component redraws"
        );
        let damage = secondary_damage
            .take_for(&win_root)
            .expect("secondary window must get bounded view damage, not whole-window");
        assert!(!damage.is_empty());
        for d in &damage {
            assert!(
                d.left >= 13.0 && d.top >= 23.0 && d.right <= 97.0 && d.bottom <= 67.0,
                "{damage:?}"
            );
        }

        // A composed component in the secondary window falls back to whole
        // secondary-window damage while keeping the main window untouched.
        let comp = component_item(&surface, 20).expect("hosted component item");
        comp.composes.set(true);
        assert!(!comp.clips_to_bounds());
        surface.invalidate_area(sentinel);
        redraw_view(&surface, 20);
        assert_eq!(surface.whole_change(), whole_before);
        assert_eq!(
            surface.take_damage(),
            Some(vec![sentinel]),
            "main window must stay clean for composed secondary-window component"
        );
        assert!(
            secondary_damage.take_for(&win_root).is_none(),
            "composed component must not report a bounded drawn_area"
        );

        // An unmounted node id is a no-op on both windows (neither invalidates
        // whole nor adds any damage rect).
        surface.invalidate_area(sentinel);
        secondary_damage.area(sentinel);
        redraw_view(&surface, 999);
        assert_eq!(surface.whole_change(), whole_before);
        assert_eq!(surface.take_damage(), Some(vec![sentinel]));
        assert_eq!(secondary_damage.take_for(&win_root), Some(vec![sentinel]));
    }

    #[test]
    fn draw_placeholder_paints_centered_text_without_panicking() {
        struct Placeholder(&'static str);

        impl Hosted for Placeholder {
            fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
                draw_placeholder(cx, size, self.0);
            }
        }

        assert!(placeholder_format().is_some());
        let Ok(mut harness) = crate::render::TestFrameHarness::new((240, 80), 1.0) else {
            return;
        };
        let empty = Surface::new(Default::default());
        empty.resized((240, 80), 1.0);
        harness.draw_whole(&empty).unwrap();
        let blank = harness.read_all().unwrap();

        let surface = Surface::new(Default::default());
        surface.resized((240, 80), 1.0);
        let view = NshView::new(2, nsh_core::ViewKind::View);
        view.state_mut().frame = crate::geom::rect(0.0, 0.0, 240.0, 80.0);
        let item: Rc<dyn Hosted> = Rc::new(Placeholder("WebView is not available in this build"));
        view.set_native(&item, bounds(240.0, 80.0));
        view.insert_before(&surface.root, None);
        harness.draw_whole(&surface).unwrap();
        let drawn = harness.read_all().unwrap();
        assert_ne!(drawn, blank, "placeholder text must paint visible pixels");

        // Narrow and empty boxes clamp the text layout rectangle without panicking.
        for (w, h) in [(10.0, 10.0), (0.0, 0.0)] {
            view.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
            view.set_native(&item, bounds(w, h));
            harness.draw_whole(&surface).unwrap();
        }
    }

    #[cfg(not(feature = "webview"))]
    #[test]
    fn webview_without_feature_hosts_placeholder_without_duplicate_error() {
        use nsh_core::{EventMask, MountBatch, MountItem, ROOT_ID, ViewKind};

        let surface = Surface::new(Default::default());
        surface.resized((240, 80), 1.0);
        surface.record_events();

        let mut events = EventMask::default();
        events.set(EventKind::Error, true);
        surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 2,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: 2,
                    before: None,
                },
                MountItem::Frame {
                    id: 2,
                    frame: crate::geom::rect(0.0, 0.0, 240.0, 80.0),
                },
                MountItem::Events { id: 2, events },
                MountItem::NativeProps {
                    id: 2,
                    props: NativeProps::WebView(Box::default()),
                },
            ],
        });

        {
            let hosts = surface.native.hosts.borrow();
            assert!(matches!(hosts.get(&2), Some(Host::Web(_))));
            let item = hosts.get(&2).unwrap().item();
            assert!(!item.hit(10.0, 10.0, (240.0, 80.0)));
            assert!(item.clips_to_bounds());
        }
        assert!(component_item(&surface, 2).is_none());

        // The core emits the unavailable Error event via `Environment::web_views: false`;
        // the platform placeholder must not emit a duplicate Error.
        assert!(surface.take_events().is_empty());

        // Rendering draws the placeholder without panicking.
        if let Ok(mut harness) = crate::render::TestFrameHarness::new((240, 80), 1.0) {
            let empty = Surface::new(Default::default());
            empty.resized((240, 80), 1.0);
            harness.draw_whole(&empty).unwrap();
            let blank = harness.read_all().unwrap();
            harness.draw_whole(&surface).unwrap();
            let drawn = harness.read_all().unwrap();
            assert_ne!(
                drawn, blank,
                "WebView placeholder must paint visible pixels"
            );
        }

        // Subsequent props and commands are safe no-ops on the placeholder.
        surface.apply(&MountBatch {
            items: vec![
                MountItem::NativeProps {
                    id: 2,
                    props: NativeProps::WebView(Box::default()),
                },
                MountItem::Command {
                    id: 2,
                    command: Command::Reload,
                },
            ],
        });
        assert!(surface.take_events().is_empty());

        // Deleting removes the placeholder host cleanly.
        surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 2 }],
        });
        assert!(!surface.native.hosts.borrow().contains_key(&2));
    }

    /// A component whose window is an embedded `AppView`'s.
    struct EmbeddedWindow(HWND);
    impl NativeComponent for EmbeddedWindow {
        fn set_prop(&mut self, _: &str, _: Option<&JsonValue>) {}
        fn window(&self) -> Option<HWND> {
            Some(self.0)
        }
    }

    #[nsh_core::prelude::component]
    fn EmptyHost() -> impl nsh_core::prelude::IntoElement {
        nsh_core::prelude::view()
    }

    /// The placement the embedded tests bind a panel at.
    fn panel_placement() -> crate::compose::Placement {
        crate::compose::Placement {
            matrix: windows_numerics::Matrix3x2::translation(20.0, 20.0),
            size: (120, 80),
            clip: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: 300.0,
                bottom: 200.0,
            },
            radii: [0.0; 4],
            continuous: false,
            alpha: 1.0,
        }
    }

    /// A host window with a `demo.panel`-style component (node 60 at
    /// 20,20,120x80) returning a child `AppView`'s window, not yet
    /// painted: `(host, child surface, item, child window)`.
    type EmbeddedSetup = (
        Rc<crate::app::AppView>,
        Rc<Surface>,
        Rc<ComponentItem>,
        HWND,
    );

    fn embedded_setup(name: &'static str) -> Option<EmbeddedSetup> {
        use nsh_core::{MountBatch, MountItem, ViewKind};

        if crate::gfx::get().is_err() {
            return None;
        }
        let host = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (300, 200),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let child = crate::app::AppView::new(
            Some(host.hwnd()),
            crate::app::AppOptions {
                size: (120, 80),
                ..Default::default()
            },
        )
        .unwrap();
        let child_surface = child.surface().clone();
        let hwnd = child.hwnd();
        host.register_component(name, Rc::new(move |_| Box::new(EmbeddedWindow(hwnd))));
        let host_surface = host.surface();
        host_surface.start(nsh_engine::EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<EmptyHost>(|| ()),
        )));
        let (w, h) = host_surface.size();
        host_surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
        host_surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 60,
                    kind: ViewKind::Native,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 60,
                    before: None,
                },
                MountItem::Frame {
                    id: 60,
                    frame: crate::geom::rect(20.0, 20.0, 120.0, 80.0),
                },
                MountItem::Component {
                    id: 60,
                    name: name.into(),
                },
            ],
        });
        let item = component_item(host_surface, 60).unwrap();
        Some((host, child_surface, item, hwnd))
    }

    /// A component returning an embedded `AppView`'s window is composed in
    /// the host window's tree: the child surface's tree hangs under the
    /// host's panel portal, its window stays for input, and deleting the
    /// component puts its tree back on its own window.
    #[test]
    fn an_embedded_app_view_stacks_in_its_hosts_composition() {
        use nsh_core::{MountBatch, MountItem, ViewKind};
        use windows::Win32::{
            Foundation::{LPARAM, POINT},
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{SendMessageW, WM_NCHITTEST},
        };

        let Some((host, child_surface, item, child_hwnd)) = embedded_setup("test/embedded") else {
            return;
        };
        let host_surface = host.surface();
        assert!(
            child_surface.base.borrow().is_some(),
            "an embedded window draws into composition from its first frame"
        );
        assert!(crate::window::embedded_surface(child_hwnd).is_some());
        assert!(!child_surface.is_embedded());
        assert!(item.embedded.borrow().is_some());
        assert!(item.keeps_child_window());

        // A sibling drawn after the panel covers the pointer there, not
        // where the panel alone is.
        host_surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 61,
                    kind: ViewKind::View,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 61,
                    before: None,
                },
                MountItem::Frame {
                    id: 61,
                    frame: crate::geom::rect(90.0, 20.0, 60.0, 80.0),
                },
            ],
        });
        let panel_view = host_surface.view(60).expect("panel view");
        assert!(crate::input::is_covered(
            &host_surface.root,
            &panel_view,
            100.0,
            40.0
        ));
        assert!(!crate::input::is_covered(
            &host_surface.root,
            &panel_view,
            40.0,
            40.0
        ));

        host_surface.paint();
        assert!(item.composed.borrow().is_some());
        assert!(item.portal.borrow().is_some());
        assert!(child_surface.is_embedded());
        assert!(
            child_surface
                .base
                .borrow()
                .as_ref()
                .is_some_and(|c| c.nested())
        );

        // The child window passes the pointer to the host where the
        // sibling covers the panel, and keeps it where the panel alone is.
        host_surface.paint();
        let scale = host_surface.scale();
        let hit_test = |x: i32, y: i32| {
            let mut at = POINT {
                x: (x as f32 * scale).round() as i32,
                y: (y as f32 * scale).round() as i32,
            };
            // SAFETY: plain call on this test's own host window.
            unsafe {
                let _ = ClientToScreen(host.hwnd(), &mut at);
                SendMessageW(
                    child_hwnd,
                    WM_NCHITTEST,
                    None,
                    Some(LPARAM(
                        (((at.y as u16 as i32) << 16) | (at.x as u16 as i32)) as isize,
                    )),
                )
                .0
            }
        };
        assert_eq!(hit_test(100, 40), -1, "HTTRANSPARENT under the sibling");
        assert_ne!(hit_test(40, 40), -1, "the panel keeps its own pointer");

        host_surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 60 }],
        });
        assert!(!child_surface.is_embedded());
        assert!(
            child_surface
                .base
                .borrow()
                .as_ref()
                .is_none_or(|c| !c.nested())
        );
        assert!(
            child_surface.composition().is_none(),
            "no composition is restored after leaving (none was had)"
        );
        host.stop();
        // SAFETY: destroying this test's own host window also destroys its child.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host.hwnd()) };
    }

    /// Moving the component's view to another window of the host surface
    /// rebinds the embedded tree under a new portal there, and the old
    /// window closing afterwards leaves the new binding alone.
    #[test]
    fn an_embedded_app_view_moves_with_its_view_to_another_window() {
        let Some((host, child_surface, item, _child_hwnd)) = embedded_setup("test/embedded-move")
        else {
            return;
        };
        let host_surface = host.surface();
        host_surface.paint();
        let first_portal = item.portal.borrow().clone().expect("a portal");
        assert!(
            child_surface
                .base
                .borrow()
                .as_ref()
                .is_some_and(|c| c.nested())
        );

        let owner_b = crate::app_window::tests::open_test_window(host_surface, 7, None);
        crate::window::fit_content(owner_b, (300, 200));
        let root_b = crate::app_window::root_view(host_surface, 7).expect("window B root");
        let view = host_surface.view(60).expect("component view");
        view.insert_before(&root_b, None);

        let at = panel_placement();
        assert!(item.compose_at_in(owner_b, Some(&at), &[]));
        let (_, composition_b) =
            crate::app_window::compose(host_surface, 7).expect("B composition");
        assert!(child_surface.is_embedded());
        assert!(child_surface.base.borrow().as_ref().is_some_and(|c| {
            c.nested() && c.device().as_raw() == composition_b.device().as_raw()
        }));
        assert!(
            item.portal
                .borrow()
                .as_ref()
                .is_some_and(|p| p.visual().as_raw() != first_portal.visual().as_raw())
        );
        // One host view per embedded surface: a second view's embed is
        // refused, and the standing binding is untouched.
        let rival = crate::compose::Portal::new(composition_b.clone()).unwrap();
        assert!(matches!(
            child_surface.embed_under(host_surface, 61, &composition_b, &rival),
            Err(crate::surface::EmbedRefusal::HeldByOther)
        ));
        assert!(item.compose_at_in(owner_b, Some(&at), &[]));

        window_closing(host_surface, host.hwnd());
        assert!(item.compose_at_in(owner_b, Some(&at), &[]));
        assert!(
            child_surface
                .base
                .borrow()
                .as_ref()
                .is_some_and(|c| c.nested())
        );

        crate::app_window::close_all(host_surface);
        host.stop();
        // SAFETY: destroying this test's own host window also destroys its child.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host.hwnd()) };
    }

    /// Deleting the last composed component releases the host surface's
    /// composition (installed by `compose` for it): partial frames resume.
    #[test]
    fn deleting_the_component_releases_the_hosts_composition() {
        use nsh_core::MountItem;

        let Some((host, _child, _item, _hwnd)) = embedded_setup("test/embedded-release") else {
            return;
        };
        let host_surface = host.surface();
        host_surface.paint();
        assert!(
            host_surface.composition().is_some(),
            "bound for the embedded component"
        );
        host_surface.apply(&nsh_core::MountBatch {
            items: vec![MountItem::Delete { id: 60 }],
        });
        assert!(
            host_surface.composition().is_none(),
            "no hosted item remains"
        );
        host.stop();
        // SAFETY: destroying this test's own host window also destroys its child.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host.hwnd()) };
    }

    /// A second host's view of the same child waits while the first holds
    /// it; when the first lets go, the letting-go transplant wakes the
    /// waiting host (damage posted) and its bind then nests the child
    /// there.
    #[test]
    fn a_waiting_view_nests_when_the_holder_lets_go() {
        use nsh_core::{MountBatch, MountItem, ViewKind};

        let Some((host_a, child_surface, _item_a, child_hwnd)) =
            embedded_setup("test/embedded-wake-a")
        else {
            return;
        };
        let surface_a = host_a.surface();
        surface_a.paint();
        assert!(child_surface.is_embedded(), "nested under the first host");

        let host_b = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (300, 200),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let hwnd_b = host_b.hwnd();
        host_b.register_component(
            "test/embedded-wake-b",
            Rc::new(move |_| Box::new(EmbeddedWindow(child_hwnd))),
        );
        let surface_b = host_b.surface();
        surface_b.start(nsh_engine::EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<EmptyHost>(|| ()),
        )));
        let (w, h) = surface_b.size();
        surface_b.root.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
        surface_b.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 61,
                    kind: ViewKind::Native,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 61,
                    before: None,
                },
                MountItem::Frame {
                    id: 61,
                    frame: crate::geom::rect(20.0, 20.0, 120.0, 80.0),
                },
                MountItem::Component {
                    id: 61,
                    name: "test/embedded-wake-b".into(),
                },
            ],
        });
        let item_b = component_item(surface_b, 61).unwrap();
        surface_b.paint();
        assert!(
            item_b.portal.borrow().is_none(),
            "held by the first host: not nested here yet"
        );
        assert!(
            child_surface
                .embedded_in()
                .is_some_and(|(h, _)| h.upgrade().is_some_and(|s| Rc::ptr_eq(&s, surface_a)))
        );
        assert!(surface_b.paint_until(|| !surface_b.has_damage()));

        surface_a.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 60 }],
        });
        assert!(!child_surface.is_embedded(), "let go");
        assert!(
            surface_b.has_damage(),
            "the letting-go transplant woke the waiting host"
        );
        // Its bind nests it (driven at the seam, as in the move test:
        // after the failed bind created and dropped a composition, the
        // hidden window's frame target can sit in retry).
        let at = panel_placement();
        assert!(
            item_b.compose_at_in(hwnd_b, Some(&at), &[]),
            "binds after the holder let go"
        );
        assert!(
            child_surface
                .embedded_in()
                .is_some_and(|(h, _)| h.upgrade().is_some_and(|s| Rc::ptr_eq(&s, surface_b))),
            "nested under the waiting host"
        );
        assert!(item_b.portal.borrow().is_some());

        surface_b.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 61 }],
        });
        host_b.stop();
        host_a.stop();
        // SAFETY: destroying this test's own windows; the child window's
        // parent is the second host's by now.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd_b);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host_a.hwnd());
        }
    }

    /// A waiting second host takes over a panel holding a web view: on
    /// the holder letting go it is woken, its bind nests the panel, and
    /// the web portal is arranged in the nested tree (the remount path
    /// through the waiting registration).
    #[cfg(feature = "webview")]
    #[test]
    fn a_waiting_host_takes_over_a_panel_with_a_web_view() {
        use nsh_core::{MountBatch, MountItem, ViewKind};

        if crate::gfx::get().is_err() {
            return;
        }
        let host_a = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (300, 200),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let child = crate::app::AppView::new(
            Some(host_a.hwnd()),
            crate::app::AppOptions {
                size: (120, 80),
                ..Default::default()
            },
        )
        .unwrap();
        let child_surface = child.surface().clone();
        let child_hwnd = child.hwnd();
        child_surface.start(nsh_engine::EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<EmptyHost>(|| ()),
        )));
        crate::window::fit_content(child_hwnd, (120, 80));
        let (w, h) = child_surface.size();
        child_surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
        child_surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 70,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 70,
                    before: None,
                },
                MountItem::Frame {
                    id: 70,
                    frame: crate::geom::rect(0.0, 0.0, 120.0, 80.0),
                },
            ],
        });
        child_surface.paint();
        assert!(child_surface.composition().is_some(), "the web view bound");

        let mount = |id, name: &str| MountBatch {
            items: vec![
                MountItem::Create {
                    id,
                    kind: ViewKind::Native,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: crate::geom::rect(20.0, 20.0, 120.0, 80.0),
                },
                MountItem::Component {
                    id,
                    name: name.into(),
                },
            ],
        };
        let at = panel_placement();

        host_a.register_component(
            "test/waitweb-a",
            Rc::new(move |_| Box::new(EmbeddedWindow(child_hwnd))),
        );
        let surface_a = host_a.surface();
        surface_a.start(nsh_engine::EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<EmptyHost>(|| ()),
        )));
        let (w, h) = surface_a.size();
        surface_a.root.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
        surface_a.apply(&mount(60, "test/waitweb-a"));
        assert!(
            component_item(surface_a, 60)
                .unwrap()
                .compose_at_in(host_a.hwnd(), Some(&at), &[]),
            "the first host binds"
        );
        assert!(child_surface.is_embedded());

        let host_b = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (300, 200),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let hwnd_b = host_b.hwnd();
        host_b.register_component(
            "test/waitweb-b",
            Rc::new(move |_| Box::new(EmbeddedWindow(child_hwnd))),
        );
        let surface_b = host_b.surface();
        surface_b.start(nsh_engine::EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<EmptyHost>(|| ()),
        )));
        let (w, h) = surface_b.size();
        surface_b.root.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
        surface_b.apply(&mount(61, "test/waitweb-b"));
        let item_b = component_item(surface_b, 61).unwrap();
        assert!(
            !item_b.compose_at_in(hwnd_b, Some(&at), &[]),
            "held by the first host"
        );
        assert!(surface_b.paint_until(|| !surface_b.has_damage()));

        surface_a.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 60 }],
        });
        assert!(!child_surface.is_embedded(), "let go");
        assert!(
            surface_b.has_damage(),
            "the letting-go transplant woke the waiting host"
        );
        assert!(
            item_b.compose_at_in(hwnd_b, Some(&at), &[]),
            "the waiting host binds"
        );
        assert!(child_surface.is_embedded());
        assert!(
            child_surface.composition().is_some(),
            "restored for the web view at takeover"
        );
        assert!(
            child_surface.paint_until(|| {
                let nested = child_surface.base.borrow().clone();
                nested.expect("the nested tree").arranged_count() >= 1
            }),
            "the web portal is arranged in the nested tree"
        );

        surface_b.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 61 }],
        });
        host_b.stop();
        host_a.stop();
        child.stop();
        // SAFETY: destroying this test's own windows; the child window's
        // parent is the second host's by now.
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd_b);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host_a.hwnd());
        }
    }

    /// Same batch, create-first: a new view takes the same child in the
    /// batch that deletes the old view. The old view's detach lets the
    /// child go, and the new view's bind nests it (not stranded as a
    /// plain child window until remounted).
    #[test]
    fn a_same_batch_takeover_nests_the_new_view() {
        use nsh_core::{MountBatch, MountItem, ViewKind};

        let Some((host, child_surface, _item, _hwnd)) = embedded_setup("test/embedded-same-batch")
        else {
            return;
        };
        let host_surface = host.surface();
        host_surface.paint();
        assert!(child_surface.is_embedded(), "nested under view 60");

        host_surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 61,
                    kind: ViewKind::Native,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 61,
                    before: None,
                },
                MountItem::Frame {
                    id: 61,
                    frame: crate::geom::rect(20.0, 20.0, 120.0, 80.0),
                },
                MountItem::Component {
                    id: 61,
                    name: "test/embedded-same-batch".into(),
                },
                MountItem::Delete { id: 60 },
            ],
        });
        assert!(!child_surface.is_embedded(), "the old view let go");
        let item_b = component_item(host_surface, 61).unwrap();
        // Frames until the bind lands: the same-batch transplant churn
        // can leave the hidden window's frame target retrying, and the
        // retry timer fires only when messages are pumped.
        assert!(
            host_surface.paint_until(|| item_b.portal.borrow().is_some()),
            "the new view bound"
        );
        assert!(
            child_surface.embedded_in().is_some_and(
                |(h, id)| id == 61 && h.upgrade().is_some_and(|s| Rc::ptr_eq(&s, host_surface))
            ),
            "nested under the new view"
        );

        host_surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 61 }],
        });
        host.stop();
        // SAFETY: destroying this test's own host window also destroys its child.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host.hwnd()) };
    }

    /// A panel holding a web view, detached and remounted, keeps a
    /// composition at the remount's embed: the web view counts as bound
    /// and never re-asks for one, so without it its portal is never
    /// arranged into the tree.
    #[cfg(feature = "webview")]
    #[test]
    fn a_remounted_panel_keeps_its_composition_for_its_web_view() {
        use nsh_core::{MountBatch, MountItem, ViewKind};

        if crate::gfx::get().is_err() {
            return;
        }
        let host = crate::app::AppView::new(
            None,
            crate::app::AppOptions {
                size: (300, 200),
                skip_taskbar: true,
                ..Default::default()
            },
        )
        .unwrap();
        let child = crate::app::AppView::new(
            Some(host.hwnd()),
            crate::app::AppOptions {
                size: (120, 80),
                ..Default::default()
            },
        )
        .unwrap();
        let child_surface = child.surface().clone();
        let child_hwnd = child.hwnd();
        child_surface.start(nsh_engine::EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<EmptyHost>(|| ()),
        )));
        crate::window::fit_content(child_hwnd, (120, 80));
        let (w, h) = child_surface.size();
        child_surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
        child_surface.apply(&MountBatch {
            items: vec![
                MountItem::Create {
                    id: 70,
                    kind: ViewKind::WebView,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: 70,
                    before: None,
                },
                MountItem::Frame {
                    id: 70,
                    frame: crate::geom::rect(0.0, 0.0, 120.0, 80.0),
                },
            ],
        });
        child_surface.paint();
        assert!(
            child_surface.composition().is_some(),
            "the web view bound the panel's own composition"
        );

        host.register_component(
            "test/remount-panel",
            Rc::new(move |_| Box::new(EmbeddedWindow(child_hwnd))),
        );
        let host_surface = host.surface();
        host_surface.start(nsh_engine::EngineConfig::new(nsh_engine::App::Rust(
            nsh_core::element::Root::new::<EmptyHost>(|| ()),
        )));
        let (w, h) = host_surface.size();
        host_surface.root.state_mut().frame = crate::geom::rect(0.0, 0.0, w, h);
        let mount = |id| MountBatch {
            items: vec![
                MountItem::Create {
                    id,
                    kind: ViewKind::Native,
                },
                MountItem::Insert {
                    parent: nsh_core::ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: crate::geom::rect(20.0, 20.0, 120.0, 80.0),
                },
                MountItem::Component {
                    id,
                    name: "test/remount-panel".into(),
                },
            ],
        };
        // Driven at the bind seam: a hidden test window's frame can sit
        // in target retry for several paints.
        let at = panel_placement();
        host_surface.apply(&mount(60));
        assert!(
            component_item(host_surface, 60)
                .unwrap()
                .compose_at_in(host.hwnd(), Some(&at), &[]),
            "binds and nests"
        );
        assert!(child_surface.is_embedded());
        host_surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 60 }],
        });
        assert!(!child_surface.is_embedded());
        assert!(child_surface.composition().is_none(), "detach cleared it");

        host_surface.apply(&mount(61));
        assert!(
            component_item(host_surface, 61)
                .unwrap()
                .compose_at_in(host.hwnd(), Some(&at), &[]),
            "binds and nests again"
        );
        assert!(child_surface.is_embedded());
        assert!(
            child_surface.composition().is_some(),
            "restored at the remount's embed: the web view never re-asks"
        );
        assert!(
            child_surface.paint_until(|| {
                let nested = child_surface.base.borrow().clone();
                nested.expect("the nested tree").arranged_count() >= 1
            }),
            "the web portal is arranged in the nested tree"
        );

        // Closing the web view releases the composition on the
        // remounted panel: it was restored for the web view, not pinned.
        child_surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 70 }],
        });
        assert!(
            child_surface.paint_until(|| child_surface.composition().is_none()),
            "released with the web view"
        );

        host_surface.apply(&MountBatch {
            items: vec![MountItem::Delete { id: 61 }],
        });
        host.stop();
        child.stop();
        // SAFETY: destroying this test's own host window also destroys its child.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host.hwnd()) };
    }

    /// While embedded, the panel window taking a new size (the host sizes
    /// it to the placement's bounds, e.g. a rotation's AABB) does not
    /// resize the surface: it lays out at its placement size.
    #[test]
    fn an_embedded_surface_ignores_its_windows_size() {
        use windows::Win32::UI::WindowsAndMessaging::{SWP_NOMOVE, SetWindowPos};

        let Some((host, child_surface, _item, child_hwnd)) = embedded_setup("test/embedded-size")
        else {
            return;
        };
        let host_surface = host.surface();
        host_surface.paint();
        assert!(child_surface.is_embedded());
        let before = child_surface.pixel_size();
        // SAFETY: resizing this test's own child window.
        unsafe {
            let _ = SetWindowPos(child_hwnd, None, 0, 0, 400, 300, SWP_NOMOVE);
        }
        crate::window::sync_size_now(&child_surface, child_hwnd);
        assert_eq!(
            child_surface.pixel_size(),
            before,
            "the placement size stands"
        );
        // A scale-only drift (same pixels) is likewise corrected at the
        // bind seam, at the child's own DPI.
        child_surface.resized(before, 2.0);
        let item = component_item(host_surface, 60).unwrap();
        assert!(item.compose_at_in(host.hwnd(), Some(&panel_placement()), &[]));
        assert_eq!(
            child_surface.scale(),
            crate::window::dpi(child_hwnd) as f32 / 96.0,
            "the child's own DPI scale is restored"
        );
        host.stop();
        // SAFETY: destroying this test's own host window also destroys its child.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(host.hwnd()) };
    }

    /// A plain Win32 parent's child is not composition-shown at creation:
    /// it keeps the HWND swap chain and opaque background.
    #[test]
    fn a_plain_win32_parents_child_keeps_its_hwnd_swap_chain() {
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WINDOW_STYLE, WS_POPUP, WS_VISIBLE,
            },
            core::w,
        };

        // SAFETY: this test's own top-level window.
        let parent = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("plain parent"),
                WINDOW_STYLE(WS_POPUP.0 | WS_VISIBLE.0),
                0,
                0,
                300,
                200,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let child = crate::app::AppView::new(
            Some(parent),
            crate::app::AppOptions {
                size: (120, 80),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(child.surface().base.borrow().is_none());
        assert!(!child.surface().own_composition.get());
        assert!(crate::window::embedded_surface(child.hwnd()).is_none());
        child.surface().paint();
        assert!(
            child
                .surface()
                .swap
                .borrow()
                .as_ref()
                .is_some_and(|swap| !swap.premultiplied()),
            "a plain child draws into its opaque HWND swap chain"
        );
        // SAFETY: destroying the parent destroys its child too.
        let _ = unsafe { DestroyWindow(parent) };
    }
}
