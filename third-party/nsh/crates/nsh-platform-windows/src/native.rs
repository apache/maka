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
//!   forwards to the page what nsh's hit testing gives it.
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

pub(crate) fn clear_thread_cache() {
    #[cfg(feature = "media")]
    video::clear_thread_cache();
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
    Bounds, Command, Cursor, EventKind, EventPayload, NativeProps, NodeId, PayloadValue, Points,
    Size, geometry::Point,
};
use nsh_engine::{Access, EngineControl};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value as JsonValue;
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            DirectComposition::{IDCompositionDesktopDevice, IDCompositionVisual2},
            Gdi::{
                CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, RGN_AND, SetWindowRgn,
            },
        },
        UI::WindowsAndMessaging::{
            GWL_STYLE, GetWindowLongPtrW, HWND_TOP, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER,
            SWP_SHOWWINDOW, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_CHILD,
            WS_CLIPSIBLINGS, WS_POPUP,
        },
    },
    core::Interface,
};

use crate::{
    compose::Composition,
    image::AssetBase,
    render::DrawCx,
    surface::Surface,
    view::{Hosted, NshView},
};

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
    /// (`None`: it was not drawn, and its visual is out of the window's
    /// tree): the component sets its visual to it (its transform, clip,
    /// corners and opacity), and the window commits its composition after.
    /// A window that closes while the component lives does not call it with
    /// `None`; the component drops with its view.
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
    /// hits (moves, then [`PointerKind::Leave`]). Only the left button: the
    /// others stay with its view. True when it took the event; a press it
    /// declines goes to the views below.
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

    /// What the component draws changed: the window draws again (from any
    /// thread).
    pub fn redraw(&self) {
        let key = self.surface;
        self.ui.invoke(move || {
            if let Some(surface) = Surface::by_key(key) {
                surface.invalidate();
            }
        });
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
    Component(Rc<ComponentItem>),
}

impl Host {
    fn item(&self) -> Rc<dyn Hosted> {
        match self {
            #[cfg(feature = "media")]
            Host::Video(v) => v.clone(),
            #[cfg(feature = "webview")]
            Host::Web(w) => w.clone(),
            Host::Component(c) => c.clone(),
        }
    }

    fn component(&self) -> Option<Rc<ComponentItem>> {
        match self {
            Host::Component(c) => Some(c.clone()),
            #[cfg(any(feature = "webview", feature = "media"))]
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
        _ => Host::Component(Rc::new(ComponentItem {
            surface: Rc::downgrade(surface),
            id,
            view: view.downgrade(),
            component: RefCell::new(None),
            window: Cell::new(None),
            parent: Cell::new(None),
            placement: Placement::default(),
            composes: Cell::new(false),
            fallback_owners: RefCell::new(Vec::new()),
            last_visual_origin: RefCell::new(None),
            composed: RefCell::new(None),
        })),
    };
    fill(view, &host.item());
    surface.native.hosts.borrow_mut().insert(id, host);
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

/// The view's frame changed: its item fills it again.
pub(crate) fn resized(view: &NshView) {
    let mut s = view.state_mut();
    let rect = bounds(s.frame.size.width.0, s.frame.size.height.0);
    for native in &mut s.natives {
        native.rect = rect;
    }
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
    if let Some(hwnd) = made.window() {
        // A child of the window its view shows in (it moves with the view
        // to another window, [`ComponentItem::placed_in`]).
        let parent = crate::app_window::hwnd_showing(surface, view);
        item.window.set(Some(hwnd));
        if adopt(parent, hwnd) {
            item.parent.set(Some(parent));
        }
    }
    item.composes.set(made.composed());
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
    let Some(mut component) = item.component.borrow_mut().take() else {
        return;
    };
    for (name, value) in props {
        component.set_prop(name, value.as_ref());
    }
    *item.component.borrow_mut() = Some(component);
    view.changed();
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
        (Some(HostRef::Component(item)), Command::Native { name, args }) => {
            let Some(mut component) = item.component.borrow_mut().take() else {
                return;
            };
            component.command(name, args);
            *item.component.borrow_mut() = Some(component);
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
    Component(Rc<ComponentItem>),
}

impl Host {
    fn item_ref(&self) -> HostRef {
        match self {
            #[cfg(feature = "media")]
            Host::Video(v) => HostRef::Video(v.clone()),
            #[cfg(feature = "webview")]
            Host::Web(w) => HostRef::Web(w.clone()),
            Host::Component(c) => HostRef::Component(c.clone()),
        }
    }
}

/// Content that takes the keyboard (a dialog, a modal) comes over the
/// views: a page that had the focus gives it back to the window, as a web
/// view resigns first responder when something is presented over it.
pub(crate) fn take_keyboard(surface: &Surface, window: NodeId) {
    let hwnd = if window == nsh_core::ROOT_ID {
        surface.hwnd()
    } else {
        crate::app_window::hwnd_of(surface, window).unwrap_or_else(|| surface.hwnd())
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
        let Some(mut component) = item.component.borrow_mut().take() else {
            continue;
        };
        match value {
            AnimatedPropValue::Number(n) => component.set_animated_number(&name, n),
            AnimatedPropValue::Color(argb) => component.set_animated_color(&name, argb),
            _ => {}
        }
        *item.component.borrow_mut() = Some(component);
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
    /// The window it is a child of: the one its view shows in.
    parent: Cell<Option<HWND>>,
    placement: Placement,
    /// The component brings a visual ([`NativeComponent::composed`]).
    composes: Cell<bool>,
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
}

impl ComponentItem {
    /// Asks the component for its visual on the composition of `owner` (the
    /// window its view is in); rebinds if previously bound to another window.
    /// False while it is in none, or when it has no visual (then it is drawn
    /// instead).
    fn bind(&self, surface: &Surface, owner: HWND) -> bool {
        if self
            .composed
            .borrow()
            .as_ref()
            .is_some_and(|(h, _, _)| *h == owner)
        {
            return true;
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
        let Some(mut component) = self.component.borrow_mut().take() else {
            return false;
        };
        let visual = component.visual(composition.device());
        *self.component.borrow_mut() = Some(component);
        let target_id = composition.id();
        let foreign_visual = if let Some(ref visual) = visual {
            let raw = visual.as_raw();
            let foreign = self
                .last_visual_origin
                .borrow()
                .as_ref()
                .is_some_and(|(origin_id, prev)| prev.as_raw() == raw && *origin_id != target_id);
            if !foreign {
                *self.last_visual_origin.borrow_mut() = Some((target_id, visual.clone()));
            }
            foreign
        } else {
            false
        };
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
        self.fallback_owners.borrow_mut().retain(|&h| h != owner);
        *self.composed.borrow_mut() = Some((owner, composition, visual));
        // The window draws again with it in its composition.
        view.changed();
        true
    }

    fn mark_fallback_owner(&self, owner: HWND) {
        let mut owners = self.fallback_owners.borrow_mut();
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }

    fn close(&self) {
        self.composed.borrow_mut().take();
        self.last_visual_origin.borrow_mut().take();
        self.fallback_owners.borrow_mut().clear();
        if let Some(hwnd) = self.window.take() {
            // SAFETY: plain calls on a window the component made; it
            // destroys it when it drops.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        // Dropped here: the component's window goes with it.
        drop(self.component.borrow_mut().take());
    }
}

impl Hosted for ComponentItem {
    fn draw(&self, cx: &mut DrawCx<'_>, size: (f32, f32)) {
        let Ok(component) = self.component.try_borrow() else {
            return;
        };
        let Some(component) = component.as_ref() else {
            return;
        };
        cx.push_clip_rect(0.0, 0.0, size.0, size.1);
        component.draw(cx.dc, size);
        cx.pop();
    }

    fn hit(&self, x: f32, y: f32, size: (f32, f32)) -> bool {
        // By default touches go to the view (presses, gestures, the
        // responder system); a component's own window gets its input from
        // Windows. Not while its own code runs.
        let Ok(component) = self.component.try_borrow() else {
            return false;
        };
        component.as_ref().is_some_and(|c| c.hit(x, y, size))
    }

    fn pointer(&self, event: &crate::view::ItemPointer) -> bool {
        let Ok(mut slot) = self.component.try_borrow_mut() else {
            return false;
        };
        let Some(mut component) = slot.take() else {
            return false;
        };
        drop(slot);
        let took = component.pointer(&Pointer::new(event));
        *self.component.borrow_mut() = Some(component);
        took
    }

    fn cursor(&self, x: f32, y: f32) -> Option<crate::input::Cursor> {
        let component = self.component.try_borrow().ok()?;
        let cursor = component.as_ref()?.cursor(x, y)?;
        crate::input::css_cursor(cursor)
    }

    fn composed(&self) -> bool {
        self.composes.get()
    }

    fn composed_in(&self, owner: HWND) -> bool {
        self.composes.get()
            && (owner.is_invalid() || !self.fallback_owners.borrow().contains(&owner))
    }

    fn visual(&self) -> Option<IDCompositionVisual2> {
        self.composed.borrow().as_ref().map(|(_, _, v)| v.clone())
    }

    fn compose_at_in(&self, owner: HWND, at: Option<&crate::compose::Placement>) -> bool {
        if at.is_none() {
            if self
                .composed
                .borrow()
                .as_ref()
                .is_some_and(|(bound, _, _)| *bound != owner)
            {
                return false;
            }
            if let Some(component) = self.component.borrow_mut().as_mut() {
                component.placed(None);
            }
            return false;
        }
        let Some(surface) = self.surface.upgrade() else {
            return false;
        };
        if !self.bind(&surface, owner) {
            return false;
        }
        if let Some(component) = self.component.borrow_mut().as_mut() {
            component.placed(at.copied());
        }
        self.composed
            .borrow()
            .as_ref()
            .is_some_and(|(bound, _, _)| *bound == owner)
    }

    fn compose_at(&self, at: Option<&crate::compose::Placement>) {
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
        let _ = self.compose_at_in(owner, at);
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
            self.placement.apply(&surface, owner, None, hwnd, None);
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
        if self.parent.get() != Some(parent) {
            if !adopt(parent, hwnd) {
                // `adopt` hid the child before failing `SetParent`; clear
                // cached placement so returning to the previous owner at the
                // same rectangle still runs `SetWindowPos(..., SWP_SHOWWINDOW)`.
                self.placement.last.set(None);
                return;
            }
            self.parent.set(Some(parent));
            self.placement.last.set(None);
        }
        self.placement
            .apply(&surface, owner, Some(&view), hwnd, rect);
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
        let Ok(mut slot) = self.component.try_borrow_mut() else {
            return false;
        };
        let Some(mut component) = slot.take() else {
            return false;
        };
        drop(slot);
        let notch = crate::window::lines_per_notch() * 16.0;
        let took = component.wheel(&Wheel::new(x, y, event, notch));
        *self.component.borrow_mut() = Some(component);
        took
    }
}

impl Wheel {
    /// `event` at `(x, y)` (component coordinates), `notch` points to a
    /// notch.
    fn new(x: f32, y: f32, event: &crate::input::WheelEvent, notch: f32) -> Self {
        Wheel {
            x,
            y,
            dx: event.dx,
            dy: event.dy,
            notches_x: event.dx / notch,
            notches_y: event.dy / notch,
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
            item.composed.borrow_mut().take();
        }
        if item.parent.get() != Some(hwnd) {
            continue;
        }
        let reparented = if let Some(child) = item.window.get()
            && !main.is_invalid()
        {
            adopt(main, child)
        } else {
            false
        };
        item.parent.set(reparented.then_some(main));
        item.placement.last.set(None);
    }
}

/// Makes `child` (a window a component brought) a child of `parent`.
/// Returns true when `SetParent` succeeded.
fn adopt(parent: HWND, child: HWND) -> bool {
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
    /// The window rectangle, the visible part (window pixels) and the
    /// corner radius (pixels) applied; `None` while hidden.
    last: Cell<Option<(RECT, RECT, i32)>>,
}

impl Placement {
    /// Puts `hwnd` at `rect` (window pixels of `owner`, `None`: the view was
    /// not drawn), clipped to `owner`'s client area and its view's clipping
    /// ancestors and rounded with its corners. Returns the size it has
    /// (pixels) when shown.
    fn apply(
        &self,
        surface: &Surface,
        owner: HWND,
        view: Option<&NshView>,
        hwnd: HWND,
        rect: Option<RECT>,
    ) -> Option<(i32, i32)> {
        let shown = rect.and_then(|rect| {
            let view = view?;
            let (visible, radius) = clip(surface, owner, view, rect)?;
            Some((rect, visible, radius))
        });
        if shown == self.last.get() {
            return shown.map(|(r, _, _)| (r.right - r.left, r.bottom - r.top));
        }
        self.last.set(shown);
        let Some((rect, visible, radius)) = shown else {
            // SAFETY: a plain call on a live window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return None;
        };
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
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
            let whole = visible == rect && radius == 0;
            if whole {
                SetWindowRgn(hwnd, None, true);
            } else {
                let region = if radius > 0 {
                    CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2)
                } else {
                    CreateRectRgn(0, 0, w, h)
                };
                let cut = CreateRectRgn(
                    visible.left - rect.left,
                    visible.top - rect.top,
                    visible.right - rect.left,
                    visible.bottom - rect.top,
                );
                CombineRgn(Some(region), Some(region), Some(cut), RGN_AND);
                let _ = DeleteObject(cut.into());
                if SetWindowRgn(hwnd, Some(region), true) == 0 {
                    let _ = DeleteObject(region.into());
                }
            }
        }
        Some((w, h))
    }
}

/// The part of `rect` (the view's window rectangle in `owner` pixels) its
/// clipping ancestors and `owner`'s client bounds leave visible, and its corner
/// radius in `owner` pixels when it clips its own content; `None` when nothing
/// is visible.
fn clip(surface: &Surface, owner: HWND, view: &NshView, rect: RECT) -> Option<(RECT, i32)> {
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
    let mut parent = view.parent_view();
    while let Some(p) = parent {
        let clips = p.try_state().is_some_and(|s| s.clips());
        if clips {
            let (w, h) = {
                let s = p.state();
                (s.frame.size.width.0, s.frame.size.height.0)
            };
            if let Some((x, y, bw, bh)) = p.to_window().and_then(|m| m.bounds(0.0, 0.0, w, h)) {
                let r = RECT {
                    left: (x * scale).round() as i32,
                    top: (y * scale).round() as i32,
                    right: ((x + bw) * scale).round() as i32,
                    bottom: ((y + bh) * scale).round() as i32,
                };
                visible = intersect(visible, r)?;
            }
        }
        parent = p.parent_view();
    }
    let radius = view.try_state().map_or(0.0, |s| {
        if s.clips() {
            s.radii().into_iter().fold(0.0f32, f32::max)
        } else {
            0.0
        }
    });
    Some((visible, (radius * scale).round() as i32))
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

/// Where a video's source is.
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
    if let Some(path) = source.strip_prefix("asset:/") {
        let path = path.trim_start_matches('/');
        return match base {
            Some(dirs @ (AssetBase::Directory(_) | AssetBase::Directories(_))) => {
                dirs.file(path).map(Location::Path)
            }
            Some(AssetBase::Http(url)) => Some(Location::Url(format!(
                "{}/{path}",
                url.trim_end_matches('/')
            ))),
            None => None,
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let wheel = Wheel::new(12.0, 34.0, &event, 48.0);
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
        let wheel = Wheel::new(0.0, 0.0, &event, 48.0);
        assert_eq!((wheel.notches_x, wheel.notches_y), (0.25, 0.0));
        assert!(wheel.precise && !wheel.ctrl);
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

    fn item(component: Option<Box<dyn NativeComponent>>) -> ComponentItem {
        ComponentItem {
            surface: Weak::new(),
            id: 1,
            view: NshView::new(1, nsh_core::ViewKind::Native).downgrade(),
            component: RefCell::new(component),
            window: Cell::new(None),
            parent: Cell::new(None),
            placement: Placement::default(),
            composes: Cell::new(false),
            fallback_owners: RefCell::new(Vec::new()),
            last_visual_origin: RefCell::new(None),
            composed: RefCell::new(None),
        }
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
        let comp = Rc::new(ComponentItem {
            surface: Rc::downgrade(app_c.surface()),
            id: 42,
            view: view.downgrade(),
            component: RefCell::new(Some(Box::new(OnceVisual {
                cached: None,
                return_none_once: true,
                draws: draws.clone(),
            }))),
            window: Cell::new(None),
            parent: Cell::new(None),
            placement: Placement::default(),
            composes: Cell::new(true),
            fallback_owners: RefCell::new(Vec::new()),
            last_visual_origin: RefCell::new(None),
            composed: RefCell::new(None),
        });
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
}
