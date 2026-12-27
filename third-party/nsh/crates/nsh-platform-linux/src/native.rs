//! Native controls (videos, web views) and the native components the
//! embedding app registers (`nsh/native`'s `nativeComponent`).
//!
//! Each control is a GTK widget hosted in its node's view
//! ([`NshView::set_native`]) filling it: the view keeps decoration,
//! frames, touches and accessibility, as for any view, and resizes the
//! widget with its frame ([`fill`]).
//!
//! - **Videos** play through GTK's media support (`gtk::MediaFile`, which
//!   GTK backs with GStreamer): a `gtk::Picture` showing the stream, or a
//!   `gtk::Video` with GTK's playback controls when `controls` is set.
//!   GTK streams have no playback rate, so `rate` is ignored (warned once);
//!   a looping stream starts over without ending, so `onEnd` only comes
//!   for videos that do not loop.
//!   A stream GStreamer cannot play (no plug-in for its container or
//!   codec) reports `onError` (logged once, with a hint) and stops; it
//!   never reports `onLoad`.
//! - **Web views** (feature `webview`): a `WebKitWebView` (WebKitGTK 6.0)
//!   filling the view, see `web`. Without the feature (nsh built without
//!   WebKitGTK), a web view shows a neutral placeholder and ignores its
//!   commands.
//! - **Registered components**: [`AppView::register_component`] names a
//!   factory; the core creates a [`ViewKind::Native`] container, names the
//!   component ([`MountItem::Component`]) and sends its props as JSON as
//!   they change. Components emit events and report their own size through
//!   their [`ComponentContext`]. Registries belong to one `AppView` (and
//!   the views made from the same [`AppOptions`]): no globals.
//!
//! [`AppView::register_component`]: crate::AppView::register_component
//! [`AppOptions`]: crate::AppOptions
//! [`MountItem::Component`]: nsh_core::MountItem::Component

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gtk4::{self as gtk, gio, glib, prelude::*};
use nsh_core::{
    Bounds, Command, EventKind, EventPayload, FocusDirection, JsonValue, NativeProps, NodeId,
    PayloadValue, Points, ResizeMode, Size, VideoProps, ViewKind, geometry::Point,
};
use nsh_engine::EngineControl;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{image::AssetBase, surface::Surface, view::NshView};

#[cfg(feature = "webview")]
mod web;
#[cfg(feature = "webview")]
mod web_evaluation;
#[cfg(feature = "webview")]
mod web_scheme;
#[cfg(feature = "webview")]
mod webkit;

/// A native component made by a registered factory.
///
/// ```no_run
/// use gtk::prelude::*;
/// use nsh_platform_linux::{NativeComponent, gtk4 as gtk};
///
/// /// A label the app shows with a `text` prop.
/// struct Badge(gtk::Label);
///
/// impl NativeComponent for Badge {
///     fn widget(&self) -> gtk::Widget {
///         self.0.clone().upcast()
///     }
///
///     fn set_prop(&mut self, name: &str, value: Option<&serde_json::Value>) {
///         if name == "text" {
///             self.0
///                 .set_text(value.and_then(|v| v.as_str()).unwrap_or(""));
///         }
///     }
/// }
/// ```
pub trait NativeComponent {
    /// Its widget; it fills the container nsh lays out.
    fn widget(&self) -> gtk::Widget;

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

    /// NSH's keyboard focus landed on the component's view, which is a Tab
    /// stop only when its element is `focusable`: Tab
    /// ([`FocusDirection::Forward`]: its first control), Shift+Tab
    /// ([`FocusDirection::Backward`]: its last control), or `ref.focus()`
    /// ([`FocusDirection::Programmatic`]). Returns true when it moved the
    /// focus into a widget of its own (`grab_focus`); by default it
    /// declines and its view holds the focus.
    fn focus(&mut self, direction: FocusDirection) -> bool {
        let _ = direction;
        false
    }

    /// NSH's keyboard focus left the component's view, after a
    /// [`Self::focus`].
    fn blur(&mut self) {}
}

/// What a component can tell its app. Cheap to clone; usable from any
/// thread.
#[derive(Clone)]
pub struct ComponentContext {
    id: NodeId,
    control: EngineControl,
    /// Its view, reached on the main thread.
    view: glib::SendWeakRef<NshView>,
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

    /// Moves NSH's keyboard focus to the Tab stop after the component's
    /// view, as Tab from it would: a component whose own controls end hands
    /// the focus back. It moves on the main thread.
    pub fn focus_next(&self) {
        self.focus_move(true);
    }

    /// Moves NSH's keyboard focus to the Tab stop before the component's
    /// view, as Shift+Tab from it would. It moves on the main thread.
    pub fn focus_previous(&self) {
        self.focus_move(false);
    }

    fn focus_move(&self, forward: bool) {
        let view = self.view.clone();
        glib::MainContext::default().invoke(move || {
            if let Some(view) = view.upgrade() {
                focus_from(&view, forward);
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
    /// What the running app may reach (web view navigations); `None`
    /// before an app starts.
    #[cfg(feature = "webview")]
    access: RefCell<Option<Arc<nsh_engine::Access>>>,
    /// The application id: web views keep their data under it.
    #[cfg(feature = "webview")]
    app_id: RefCell<String>,
    /// The controls, by node.
    hosts: RefCell<FxHashMap<NodeId, Host>>,
    /// The component views the keyboard focus is in, NSH's
    /// ([`NativeComponent::focus`]) or a widget of their own taking it
    /// ([`focus_entered`]), until it leaves; and whether the view reported
    /// it (a focus in a widget of its own: else [`crate::key_focus`] does as
    /// for any stop). At most one per window: a window keeps its focus while
    /// another has the keyboard.
    focused: RefCell<Vec<(NshView, bool)>>,
}

impl NativeState {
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

    /// What the app that starts may reach: web views keep their
    /// navigations within its `webview` capability.
    #[cfg(feature = "webview")]
    pub(crate) fn set_access(&self, access: Arc<nsh_engine::Access>) {
        *self.access.borrow_mut() = Some(access);
    }

    /// What the app that starts may reach (nothing to keep without web
    /// views).
    #[cfg(not(feature = "webview"))]
    pub(crate) fn set_access(&self, _access: Arc<nsh_engine::Access>) {}

    /// The application id ([`crate::AppOptions::app_id`]): web views keep
    /// their data in `$XDG_DATA_HOME/<app id>/webkit`.
    #[cfg(feature = "webview")]
    pub(crate) fn set_app_id(&self, app_id: &str) {
        *self.app_id.borrow_mut() = app_id.to_owned();
    }

    /// The application id (nothing to keep without web views).
    #[cfg(not(feature = "webview"))]
    pub(crate) fn set_app_id(&self, _app_id: &str) {}

    /// Whether any web view is mounted (input then keeps pointer events
    /// from the parts of pages nsh clips off).
    #[cfg(feature = "webview")]
    pub(crate) fn has_pages(&self) -> bool {
        self.hosts
            .borrow()
            .values()
            .any(|h| matches!(h, Host::Web(WebSlot::Ready(_))))
    }

    /// Whether any web view is mounted: never without WebKitGTK.
    #[cfg(not(feature = "webview"))]
    pub(crate) fn has_pages(&self) -> bool {
        false
    }

    /// Drops every control (the app stopped): media stops playing.
    pub(crate) fn clear(&self) {
        self.focused.borrow_mut().clear();
        let hosts = std::mem::take(&mut *self.hosts.borrow_mut());
        drop(hosts);
    }
}

#[cfg(feature = "webview")]
enum WebSlot {
    Unmade,
    Ready(Box<web::WebHost>),
    Unavailable(String),
}

#[cfg(feature = "webview")]
fn emit_webview_error(surface: &Surface, id: NodeId, err: String) {
    #[cfg(test)]
    tests::record_webview_error(id, &err);
    surface.event(id, EventKind::Error, error(err));
}

fn mount_webview_placeholder(view: &NshView) {
    // Gray reads on light and dark apps alike.
    let label = gtk::Label::new(None);
    label.set_markup("<span foreground=\"#8c8c8c\">WebView is not available on Linux</span>");
    label.set_wrap(true);
    // Small boxes clip the text rather than overflow.
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_lines(3);
    label.set_justify(gtk::Justification::Center);
    label.set_halign(gtk::Align::Center);
    label.set_valign(gtk::Align::Center);
    label.set_can_target(false);
    fill(view, label.upcast_ref());
}

/// What a native view holds.
enum Host {
    Video(VideoHost),
    #[cfg(feature = "webview")]
    Web(WebSlot),
    /// A web view's placeholder (kept by the view).
    #[cfg(not(feature = "webview"))]
    Web,
    /// An isolated `<PluginSurface>` sub-surface.
    PluginSurface(crate::plugin_surface::PluginSurfaceHost),
    /// A registered component; `None` until named, or when unknown.
    Component(Option<Box<dyn NativeComponent>>),
}

/// Sets up a web view, video or component container.
pub(crate) fn create(surface: &Rc<Surface>, view: &NshView) {
    let host = match view.kind() {
        ViewKind::Video => Host::Video(VideoHost::new(surface, view)),
        #[cfg(feature = "webview")]
        ViewKind::WebView => Host::Web(WebSlot::Unmade),
        #[cfg(not(feature = "webview"))]
        ViewKind::WebView => {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                log::warn!(
                    target: "js",
                    "WebView is not available: nsh is built without WebKitGTK (feature `webview` of nsh-platform-linux); it shows a placeholder"
                );
            }
            mount_webview_placeholder(view);
            Host::Web
        }
        ViewKind::PluginSurface => {
            Host::PluginSurface(crate::plugin_surface::PluginSurfaceHost::new(surface, view))
        }
        _ => Host::Component(None),
    };
    surface.native.hosts.borrow_mut().insert(view.id(), host);
}

/// A view was deleted: its control stops (a removal animation may keep
/// the view on screen a little longer).
pub(crate) fn deleted(surface: &Rc<Surface>, view: &NshView) {
    surface
        .native
        .focused
        .borrow_mut()
        .retain(|(focused, _)| focused != view);
    let host = surface.native.hosts.borrow_mut().remove(&view.id());
    drop(host);
}

/// `NativeProps`.
pub(crate) fn props(surface: &Rc<Surface>, view: &NshView, props: &NativeProps) {
    // A web view is made with its first props (`incognito` picks its
    // network session; the core keeps it from changing afterwards),
    // outside the hosts' borrow.
    #[cfg(feature = "webview")]
    if let NativeProps::WebView(p) = props {
        let unmade = matches!(
            surface.native.hosts.borrow().get(&view.id()),
            Some(Host::Web(WebSlot::Unmade))
        );
        if unmade {
            match web::WebHost::new(surface, view, p) {
                Ok(web) => {
                    if let Some(Host::Web(slot)) =
                        surface.native.hosts.borrow_mut().get_mut(&view.id())
                    {
                        *slot = WebSlot::Ready(Box::new(web));
                    }
                }
                Err(err) => {
                    log::error!(target: "js", "web view: {err}");
                    mount_webview_placeholder(view);
                    if let Some(Host::Web(slot)) =
                        surface.native.hosts.borrow_mut().get_mut(&view.id())
                    {
                        *slot = WebSlot::Unavailable(err.clone());
                    }
                    emit_webview_error(surface, view.id(), err);
                }
            }
        }
    }
    let mut hosts = surface.native.hosts.borrow_mut();
    match (hosts.get_mut(&view.id()), props) {
        (Some(Host::Video(video)), NativeProps::Video(p)) => {
            let base = surface.native.asset_base.borrow();
            video.set(surface, view, p, base.as_ref());
        }
        #[cfg(feature = "webview")]
        (Some(Host::Web(WebSlot::Ready(web))), NativeProps::WebView(p)) => web.set(view, p),
        #[cfg(feature = "webview")]
        (Some(Host::Web(WebSlot::Unavailable(_))), NativeProps::WebView(_)) => {}
        // Nothing to configure on the placeholder.
        #[cfg(not(feature = "webview"))]
        (Some(Host::Web), NativeProps::WebView(_)) => {}
        (Some(Host::PluginSurface(plugin)), NativeProps::PluginSurface(p)) => {
            plugin.set(p, view.state().frame.size);
        }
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
    let made = factory(ComponentContext {
        id: view.id(),
        control,
        view: view.downgrade().into(),
    });
    fill(view, &made.widget());
    surface
        .native
        .hosts
        .borrow_mut()
        .insert(view.id(), Host::Component(Some(made)));
}

/// `ComponentProps`.
pub(crate) fn component_props(
    surface: &Rc<Surface>,
    view: &NshView,
    props: &[(Arc<str>, Option<JsonValue>)],
) {
    // Taken out while the app's code runs, so it may reach the surface.
    let Some(mut component) = take_component(surface, view.id()) else {
        return;
    };
    for (name, value) in props {
        component.set_prop(name, value.as_ref());
    }
    put_component(surface, view.id(), component);
}

/// A command for a web view, video or component.
pub(crate) fn command(surface: &Rc<Surface>, view: &NshView, command: &Command) {
    match command {
        Command::Seek(seconds) => {
            if let Some(Host::Video(video)) = surface.native.hosts.borrow().get(&view.id()) {
                video.seek(*seconds);
            }
        }
        Command::CaptureFrame { request, time } => {
            if let Some(Host::Video(video)) = surface.native.hosts.borrow().get(&view.id()) {
                video.capture_frame(request, *time);
            }
        }
        Command::PluginMessage(data) => {
            if let Some(Host::PluginSurface(plugin)) =
                surface.native.hosts.borrow_mut().get_mut(&view.id())
            {
                if is_plugin_attached(view) {
                    plugin.reconcile(true, view.state().frame.size);
                }
                plugin.send_message(data.clone());
            }
        }
        Command::PluginBinary(bytes) => {
            if let Some(Host::PluginSurface(plugin)) =
                surface.native.hosts.borrow_mut().get_mut(&view.id())
            {
                if is_plugin_attached(view) {
                    plugin.reconcile(true, view.state().frame.size);
                }
                plugin.send_binary(bytes.clone());
            }
        }
        Command::Native { name, args } => {
            if let Some(mut component) = take_component(surface, view.id()) {
                component.command(name, args);
                put_component(surface, view.id(), component);
            }
        }
        #[cfg(feature = "webview")]
        Command::WebViewRequest(request) => {
            // Outside the hosts' borrow: WebKit may call back at once.
            let target = match surface.native.hosts.borrow().get(&view.id()) {
                Some(Host::Web(WebSlot::Ready(web))) => Some(web.request_target()),
                _ => None,
            };
            match target {
                Some((web, shared)) => web::web_request(&web, &shared, request),
                None => surface.event(
                    view.id(),
                    EventKind::WebViewReply,
                    nsh_core::webview::reply(
                        request.id,
                        Err("the web view is not available".into()),
                    ),
                ),
            }
        }
        #[cfg(feature = "webview")]
        Command::Evaluate { .. } | Command::CancelEvaluate { .. } => {
            // Outside the hosts' borrow: a reply may come at once.
            let found = match surface.native.hosts.borrow().get(&view.id()) {
                Some(Host::Web(WebSlot::Ready(web))) => web.evaluations(),
                _ => None,
            };
            match (found, command) {
                (Some((evaluations, scripts)), Command::Evaluate { request, script }) => {
                    evaluations.start(*request, script, scripts)
                }
                (Some((evaluations, _)), Command::CancelEvaluate { request }) => {
                    evaluations.cancel(*request)
                }
                // No page (the placeholder): the request is aborted.
                (None, Command::Evaluate { request, .. }) => surface.event(
                    view.id(),
                    EventKind::WebEvaluation,
                    EventPayload::Map(vec![
                        ("id", nsh_core::PayloadValue::Number(*request as f64)),
                        (
                            "data",
                            nsh_core::PayloadValue::Str(
                                serde_json::json!({
                                    "status": "error",
                                    "code": nsh_core::element::codes::WEBVIEW_ABORTED,
                                    "message": "the web view is not available",
                                })
                                .to_string(),
                            ),
                        ),
                    ]),
                ),
                _ => {}
            }
        }
        #[cfg(feature = "webview")]
        _ => {
            // Outside the hosts' borrow: WebKit may call back at once.
            let target = match surface.native.hosts.borrow().get(&view.id()) {
                Some(Host::Web(WebSlot::Ready(web))) => Ok(Some(web.request_target())),
                Some(Host::Web(WebSlot::Unavailable(err))) => Err(err.clone()),
                _ => Ok(None),
            };
            match target {
                Ok(Some((web, shared))) => web::command(&web, &shared, command),
                Err(err) if matches!(command, Command::Reload | Command::Load(_)) => {
                    emit_webview_error(surface, view.id(), err);
                }
                _ => {}
            }
        }
        // Web view commands: the placeholder has no page.
        #[cfg(not(feature = "webview"))]
        _ => {}
    }
}

/// The web view `widget` is, or is inside (up to its node's view).
#[cfg(feature = "webview")]
pub(crate) fn page_of(widget: &gtk::Widget) -> Option<gtk::Widget> {
    let mut current = Some(widget.clone());
    while let Some(w) = current {
        if w.type_().name() == "WebKitWebView" {
            return Some(w);
        }
        if w.is::<NshView>() {
            return None;
        }
        current = w.parent();
    }
    None
}

/// The web view `widget` is in: none without WebKitGTK.
#[cfg(not(feature = "webview"))]
pub(crate) fn page_of(_widget: &gtk::Widget) -> Option<gtk::Widget> {
    None
}

/// The CSS class of a web view whose page does not scroll
/// (`scrollable: false`): wheels over it go to the scroll views around
/// it (`crate::input`).
pub(crate) const UNSCROLLABLE: &str = "nsh-unscrollable";

/// Whether view `id` holds a made component (its animated props wait until
/// it does).
pub(crate) fn has_component(surface: &Surface, id: NodeId) -> bool {
    matches!(
        surface.native.hosts.borrow().get(&id),
        Some(Host::Component(Some(_)))
    )
}

/// Bound props that moved (`Animator::write_components`): handed to their
/// components.
pub(crate) fn component_animated(
    surface: &Surface,
    moved: Vec<(NodeId, Arc<str>, nsh_core::animation::AnimatedPropValue)>,
) {
    use nsh_core::animation::AnimatedPropValue;
    for (id, name, value) in moved {
        // Taken out while the app's code runs, so it may reach the surface.
        let Some(mut component) = take_component(surface, id) else {
            continue;
        };
        match value {
            AnimatedPropValue::Number(n) => component.set_animated_number(&name, n),
            AnimatedPropValue::Color(argb) => component.set_animated_color(&name, argb),
            _ => {}
        }
        put_component(surface, id, component);
    }
}

thread_local! {
    /// The component view a `focus_next` / `focus_previous` moves the
    /// focus out of: GTK's traversal passes it.
    static LEAVING: RefCell<Option<NshView>> = const { RefCell::new(None) };
}

/// What GTK's focus traversal does at a view (`NshView::focus`).
pub(crate) enum Traversal {
    /// GTK's own (and the stops' offer, [`crate::key_focus::offer`]).
    Default,
    /// Among the component's own widgets, which have the focus, without
    /// offering its view: past the last or first, the traversal moves on.
    Within,
    /// Done: whether the focus moved.
    Done(bool),
}

/// Whether `view` is a component's view that takes NSH's keyboard focus:
/// its element is `focusable` (true, not only by taking presses) and it is
/// a stop. Other components keep GTK's traversal as before.
fn takes_focus(view: &NshView) -> bool {
    view.kind() == ViewKind::Native
        && view.state().props.focusable == Some(true)
        && crate::key_focus::is_stop(view)
}

/// The surface `view` is one of.
fn surface_of(view: &NshView) -> Option<Rc<Surface>> {
    Surface::all()
        .into_iter()
        .find(|surface| crate::window::holds(surface, view))
}

/// GTK's focus traversal reached `view` in `direction`: a `focusable`
/// component's view entered by Tab or Shift+Tab hands the focus to its
/// component ([`NativeComponent::focus`]), else holds it itself; one that
/// holds it lets Tab move on.
pub(crate) fn traverse(view: &NshView, direction: gtk::DirectionType) -> Traversal {
    if LEAVING.with_borrow(|leaving| leaving.as_ref() == Some(view)) {
        return Traversal::Done(false);
    }
    let direction = match direction {
        gtk::DirectionType::TabForward => FocusDirection::Forward,
        gtk::DirectionType::TabBackward => FocusDirection::Backward,
        _ => return Traversal::Default,
    };
    if !crate::key_focus::tabbing() || !takes_focus(view) {
        return Traversal::Default;
    }
    if view.is_focus() {
        return Traversal::Done(false);
    }
    if view.focus_child().is_some() {
        return Traversal::Within;
    }
    let Some(surface) = surface_of(view) else {
        return Traversal::Default;
    };
    Traversal::Done(hand_focus(&surface, view, direction) || hold_focus(&surface, view))
}

/// `focus()` on a `focusable` component's view: its component takes the
/// focus ([`FocusDirection::Programmatic`]), else the view does. False
/// when it is not such a view (the caller focuses it as any stop).
pub(crate) fn focus(view: &NshView) -> bool {
    if !takes_focus(view) {
        return false;
    }
    if view.focus_child().is_some() {
        return true;
    }
    let Some(surface) = surface_of(view) else {
        return false;
    };
    if !hand_focus(&surface, view, FocusDirection::Programmatic) {
        hold_focus(&surface, view);
    }
    true
}

/// Whether `view` is a `focusable` component's view whose own widgets
/// have the focus (`blur()` lets go of it).
pub(crate) fn holds_focus_within(view: &NshView) -> bool {
    view.focus_child().is_some() && takes_focus(view)
}

/// Asks the component of `view` to take the focus: true when it moved it
/// into a widget of its own, which the view then reports as its focus.
fn hand_focus(surface: &Surface, view: &NshView, direction: FocusDirection) -> bool {
    let Some(mut component) = take_component(surface, view.id()) else {
        return false;
    };
    let taken = component.focus(direction);
    put_component(surface, view.id(), component);
    if !taken || view.focus_child().is_none() {
        return false;
    }
    // The focus left whatever had it before (`focus_moved` ran meanwhile).
    // Reported once: the window's watch may have reported it already, as
    // the component's `grab_focus` moved it (`focus_entered`).
    record_focus(surface, view, true);
    true
}

/// The component declined the focus: its view holds it, as any stop.
fn hold_focus(surface: &Surface, view: &NshView) -> bool {
    view.set_focusable(true);
    if !view.grab_focus() {
        view.set_focusable(false);
        return false;
    }
    record_focus(surface, view, false);
    true
}

/// Records `view` as its window's native focus, and reports it (`report`: a focus
/// in a widget of its own) once, whichever of [`hand_focus`] and the
/// window's watch ([`focus_entered`]) comes first. [`focus_moved`] reports
/// the blur.
fn record_focus(surface: &Surface, view: &NshView, report: bool) {
    {
        let mut focused = surface.native.focused.borrow_mut();
        match focused.iter_mut().find(|(held, _)| held == view) {
            Some((_, reported)) if *reported || !report => return,
            Some((_, reported)) => *reported = true,
            None => focused.push((view.clone(), report)),
        }
    }
    if report {
        #[cfg(test)]
        tests::reported(view);
        crate::input::set_state(surface, view, nsh_core::tailwind::state::FOCUSED, true);
        surface.event(view.id(), EventKind::Focus, EventPayload::None);
    }
}

/// A window's focus came into a widget of a web view, video or component of
/// its own without NSH asking (a press into a page, which WebKit focuses
/// itself; the widget's own Tab): the view hosting it reports the focus, as
/// for a focus NSH handed it ([`hand_focus`]), and [`focus_moved`] reports
/// the blur once the focus leaves it. A native component hears the keyboard
/// focus coming into it and leaving it (`onFocusIn`, `onFocusOut`,
/// `focus-within`), however the focus got there. Runs after [`focus_moved`].
pub(crate) fn focus_entered(surface: &Surface, window: &gtk::Window) {
    let Some(focus) = GtkWindowExt::focus(window) else {
        return;
    };
    // A view focused itself is a stop: `key_focus::moved` reports it.
    if focus.is::<NshView>() {
        return;
    }
    let Some(view) = focus
        .ancestor(NshView::static_type())
        .and_downcast::<NshView>()
    else {
        return;
    };
    // A text input's own field reports its focus itself (`text_input`).
    if !surface.native.hosts.borrow().contains_key(&view.id()) {
        return;
    }
    record_focus(surface, &view, true);
}

/// A window's focus moved: a component NSH's focus landed on hears it left
/// ([`NativeComponent::blur`]), and its view reports the blur it reported
/// the focus of. Each view recorded is asked in its own window: another
/// window's focus keeps its own.
pub(crate) fn focus_moved(surface: &Surface) {
    let left: Vec<(NshView, bool)> = {
        let mut focused = surface.native.focused.borrow_mut();
        let (kept, left) = std::mem::take(&mut *focused)
            .into_iter()
            .partition(|(view, _)| view.is_focus() || view.focus_child().is_some());
        *focused = kept;
        left
    };
    for (view, reported) in left {
        if reported {
            crate::input::set_state(surface, &view, nsh_core::tailwind::state::FOCUSED, false);
            surface.event(view.id(), EventKind::Blur, EventPayload::None);
        }
        if let Some(mut component) = take_component(surface, view.id()) {
            component.blur();
            put_component(surface, view.id(), component);
        }
    }
}

/// `ComponentContext::focus_next` / `focus_previous`: Tab or Shift+Tab
/// from the component's view, past its own widgets.
fn focus_from(view: &NshView, forward: bool) {
    let Some(window) = view.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let direction = if forward {
        gtk::DirectionType::TabForward
    } else {
        gtk::DirectionType::TabBackward
    };
    // The traversal starts from the view: it holds the focus for it.
    let lent = !view.is_focus() && view.focus_child().is_none();
    if lent {
        view.set_focusable(true);
        if !view.grab_focus() {
            view.set_focusable(false);
            return;
        }
    }
    LEAVING.set(Some(view.clone()));
    crate::key_focus::tab_with(|| window.child_focus(direction));
    LEAVING.set(None);
    if lent && !view.is_focus() {
        view.set_focusable(false);
    }
}

fn take_component(surface: &Surface, id: NodeId) -> Option<Box<dyn NativeComponent>> {
    match surface.native.hosts.borrow_mut().get_mut(&id) {
        Some(Host::Component(component)) => component.take(),
        _ => None,
    }
}

fn put_component(surface: &Surface, id: NodeId, component: Box<dyn NativeComponent>) {
    // The view may have been deleted meanwhile: then the component drops.
    if let Some(Host::Component(slot)) = surface.native.hosts.borrow_mut().get_mut(&id) {
        *slot = Some(component);
    }
}

pub(crate) fn sync_plugin_environment(surface: &Surface, env: nsh_core::platform::Environment) {
    for host in surface.native.hosts.borrow().values() {
        if let Host::PluginSurface(plugin) = host {
            plugin.sync_environment(env);
        }
    }
}

pub(crate) fn sync_plugin_tokens(surface: &Surface, tokens: Option<nsh_engine::Tokens>) {
    for host in surface.native.hosts.borrow().values() {
        if let Host::PluginSurface(plugin) = host {
            plugin.sync_tokens(tokens.clone());
        }
    }
}

fn is_plugin_attached(view: &NshView) -> bool {
    let mut at: Option<gtk::Widget> = Some(view.clone().upcast());
    while let Some(w) = at {
        if let Ok(v) = w.clone().downcast::<NshView>() {
            if v.state().live.as_ref().is_some_and(|l| l.dying()) {
                return false;
            }
            if v.id() == nsh_core::ROOT_ID {
                return true;
            }
            if v.kind() == ViewKind::Modal {
                return v.root().is_some() || v.parent().is_some();
            }
        }
        at = w.parent();
    }
    false
}

pub(crate) fn removing_with_views(
    surface: &Surface,
    view: &NshView,
    views: &rustc_hash::FxHashMap<NodeId, NshView>,
) {
    let ancestor: &gtk::Widget = view.upcast_ref();
    let mut hosts = surface.native.hosts.borrow_mut();
    for (&id, host) in hosts.iter_mut() {
        if let Host::PluginSurface(plugin) = host {
            let in_subtree = id == view.id()
                || views
                    .get(&id)
                    .is_some_and(|child| child.is_ancestor(ancestor))
                || plugin.widget().is_ancestor(ancestor);
            if in_subtree {
                plugin.detach();
            }
        }
    }
}

pub(crate) fn end_batch(surface: &Surface, views: &rustc_hash::FxHashMap<NodeId, NshView>) {
    let mut hosts = surface.native.hosts.borrow_mut();
    for (&id, host) in hosts.iter_mut() {
        if let Host::PluginSurface(plugin) = host {
            let view = views.get(&id);
            let attached = view.is_some_and(is_plugin_attached);
            let size = view.map(|v| v.state().frame.size).unwrap_or_default();
            plugin.reconcile(attached, size);
        }
    }
}

pub(crate) fn plugin_resized(surface: &Surface, view: &NshView) {
    if let Some(Host::PluginSurface(plugin)) = surface.native.hosts.borrow_mut().get_mut(&view.id())
    {
        plugin.resized(view.state().frame.size);
    }
}

/// Hosts `widget` in `view`, filling it at every frame.
pub(crate) fn fill(view: &NshView, widget: &gtk::Widget) {
    host(view, widget, false);
}

/// Hosts `widget` in `view` like [`fill`], mapped only while the view has
/// a size. WebKit sizes a page's surface from its widget: mapped at 0 × 0
/// (a view's frame comes after the view) and resized a frame later, a
/// page sometimes never presents a frame and stays blank for good.
#[cfg(feature = "webview")]
fn fill_sized(view: &NshView, widget: &gtk::Widget) {
    host(view, widget, true);
}

fn host(view: &NshView, widget: &gtk::Widget, sized: bool) {
    let frame = view.state().frame;
    let has_size = |rect: Bounds<Points>| rect.size.width.0 >= 1.0 && rect.size.height.0 >= 1.0;
    let rect = bounds(frame.size.width.0, frame.size.height.0);
    view.set_native(widget, rect);
    // After `set_native`: parenting makes a widget child visible.
    if sized {
        widget.set_child_visible(has_size(rect));
    }
    let weak = view.downgrade();
    let hosted = widget.downgrade();
    // Runs at the start of the view's allocation, before it places its
    // natives: no allocation needs to be queued.
    view.on_resize(move |_, _| {
        if let Some(view) = weak.upgrade() {
            let mut s = view.state_mut();
            let rect = bounds(s.frame.size.width.0, s.frame.size.height.0);
            for native in &mut s.natives {
                native.rect = rect;
            }
            drop(s);
            if sized && let Some(widget) = hosted.upgrade() {
                widget.set_child_visible(has_size(rect));
            }
        }
    });
}

/// How a video and its poster fit their box.
fn fit(mode: ResizeMode) -> gtk::ContentFit {
    match mode {
        ResizeMode::Cover => gtk::ContentFit::Cover,
        ResizeMode::Stretch => gtk::ContentFit::Fill,
        // GTK draws no picture at its natural size in a box of another:
        // `center` shrinks it to fit, as `scale-down`.
        ResizeMode::Center | ResizeMode::ScaleDown => gtk::ContentFit::ScaleDown,
        ResizeMode::Contain => gtk::ContentFit::Contain,
    }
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

/// Where a video's source is.
#[derive(Debug, PartialEq)]
enum Location {
    /// A URI GStreamer opens (`https://`, `file://`, ...).
    Uri(String),
    /// A file path.
    Path(std::path::PathBuf),
}

/// Resolves `source` (`asset:/` URIs against `base`).
fn locate(source: &str, base: Option<&AssetBase>) -> Option<Location> {
    if let Some(path) = source.strip_prefix("asset:/") {
        let path = path.trim_start_matches('/');
        return match base {
            Some(dirs @ (AssetBase::Directory(_) | AssetBase::Directories(_))) => {
                dirs.file(path).map(Location::Path)
            }
            Some(AssetBase::Http(url)) => Some(Location::Uri(format!(
                "{}/{path}",
                url.trim_end_matches('/')
            ))),
            None => None,
        };
    }
    if source.contains("://") {
        Some(Location::Uri(source.to_owned()))
    } else if source.is_empty() {
        None
    } else {
        Some(Location::Path(source.into()))
    }
}

/// Sends a control's events to JS, when JS listens to them.
#[derive(Clone)]
struct Emitter {
    surface: Weak<Surface>,
    view: glib::WeakRef<NshView>,
    id: NodeId,
}

impl Emitter {
    /// Whether the view has a listener for `kind`.
    fn listens(&self, kind: EventKind) -> bool {
        self.view
            .upgrade()
            .is_some_and(|v| v.state().events.contains(kind))
    }

    fn emit(&self, kind: EventKind, payload: impl FnOnce() -> EventPayload) {
        if !self.listens(kind) {
            return;
        }
        if let Some(surface) = self.surface.upgrade() {
            surface.event(self.id, kind, payload());
        }
    }
}

/// What a video reported so far.
#[derive(Default)]
struct Status {
    loaded: Cell<bool>,
    failed: Cell<bool>,
    buffering: Cell<bool>,
    /// Playing was asked for (applied again once the stream is prepared).
    playing: Cell<bool>,
    /// Where the app last sought before the load (seconds): it is done then.
    seek_to: Cell<Option<f64>>,
    /// The poster, hidden when the first frame is ready.
    poster: std::cell::RefCell<Option<gtk::Picture>>,
}

impl Status {
    fn set_buffering(&self, emitter: &Emitter, buffering: bool) {
        if self.buffering.replace(buffering) != buffering {
            emitter.emit(EventKind::Buffer, || {
                EventPayload::Map(vec![("isBuffering", PayloadValue::Bool(buffering))])
            });
        }
    }
}

/// A video: its stream and the widget showing it.
struct VideoHost {
    emitter: Emitter,
    /// An `Overlay` holding the media and its poster.
    widget: Option<gtk::Widget>,
    /// A `Picture`, or a `Video` with controls, inside the overlay.
    media: Option<gtk::Widget>,
    /// The image shown until the first frame.
    poster: Option<gtk::Picture>,
    stream: Option<gtk::MediaFile>,
    status: Rc<Status>,
    /// The props applied (`None` before the first).
    props: Option<VideoProps>,
    /// Reports `onProgress`.
    progress: Option<glib::SourceId>,
    /// The stream's signal handlers, disconnected when it closes.
    handlers: Vec<glib::SignalHandlerId>,
}

/// Whether freeing a stream that has made its video sink would end GTK's own
/// EGL display, after which the window never draws again: on Wayland, the sink
/// of GTK before 4.24.2 leaves the display GStreamer wraps marked as
/// GStreamer's, so GStreamer terminates it with the sink (GTK issue 8456).
fn closing_ends_gtk_egl() -> bool {
    !gtk_marks_egl_foreign((
        gtk::major_version(),
        gtk::minor_version(),
        gtk::micro_version(),
    )) && gtk::gdk::Display::default()
        .is_some_and(|display| display.type_().name() == "GdkWaylandDisplay")
}

/// Whether this GTK's video sink leaves GTK's EGL display alone when it goes.
fn gtk_marks_egl_foreign(version: (u32, u32, u32)) -> bool {
    version >= (4, 24, 2)
}

impl VideoHost {
    fn new(surface: &Rc<Surface>, view: &NshView) -> Self {
        VideoHost {
            emitter: Emitter {
                surface: Rc::downgrade(surface),
                view: view.downgrade(),
                id: view.id(),
            },
            widget: None,
            media: None,
            poster: None,
            stream: None,
            status: Rc::default(),
            props: None,
            progress: None,
            handlers: Vec::new(),
        }
    }

    fn set(
        &mut self,
        surface: &Rc<Surface>,
        view: &NshView,
        p: &VideoProps,
        base: Option<&AssetBase>,
    ) {
        let old = self.props.take();
        let first = old.is_none();
        let old = old.unwrap_or_default();
        let reopened = first || p.source != old.source;
        if reopened {
            self.open(p.source.as_deref(), base);
        }
        if reopened || p.controls != old.controls {
            self.show(view, p.controls);
        }
        if reopened || p.poster != old.poster {
            self.clear_poster();
            self.load_poster(surface, p.poster.as_deref(), p.resize_mode);
        }
        if p.rate != 1.0 {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                log::warn!(target: "js", "Video `rate` is not supported on Linux: it plays at 1×");
            }
        }
        if let Some(stream) = &self.stream {
            stream.set_muted(p.muted);
            stream.set_volume(p.volume.clamp(0.0, 1.0) as f64);
            stream.set_loop(p.repeat);
            // `paused` is acted on when it changes (or for a new source): a
            // stream that ended, or that `gtk::Video`'s controls paused,
            // stays so when another prop (the volume, say) changes.
            if reopened || p.paused != old.paused {
                self.status.playing.set(!p.paused);
                stream.set_playing(!p.paused && !self.status.failed.get());
            }
            let waiting = !p.paused && !self.status.loaded.get() && !self.status.failed.get();
            self.status.set_buffering(&self.emitter, waiting);
        }
        if let Some(media) = &self.media {
            if let Some(picture) = media.downcast_ref::<gtk::Picture>() {
                picture.set_content_fit(fit(p.resize_mode));
            } else if let Some(video) = media.downcast_ref::<gtk::Video>() {
                video.set_loop(p.repeat);
            }
        }
        if p.resize_mode != old.resize_mode
            && let Some(poster) = &self.poster
        {
            poster.set_content_fit(fit(p.resize_mode));
        }
        if reopened || p.progress_interval_ms != old.progress_interval_ms {
            self.observe(p.progress_interval_ms);
        }
        self.props = Some(p.clone());
    }

    /// Opens `source` (or nothing).
    fn open(&mut self, source: Option<&str>, base: Option<&AssetBase>) {
        self.close();
        self.status = Rc::default();
        let Some(source) = source else { return };
        let file = match locate(source, base) {
            Some(Location::Uri(uri)) => gio::File::for_uri(&uri),
            Some(Location::Path(path)) => gio::File::for_path(path),
            None => {
                self.status.failed.set(true);
                let message = format!("{source}: no asset directory to resolve it from");
                self.emitter.emit(EventKind::Error, || error(message));
                return;
            }
        };
        let stream = gtk::MediaFile::for_file(&file);
        self.emitter
            .emit(EventKind::LoadStart, || EventPayload::None);
        let (emitter, status) = (self.emitter.clone(), self.status.clone());
        self.handlers
            .push(stream.connect_prepared_notify(move |stream| loaded(stream, &emitter, &status)));
        // The picture's size is known with the first frame, which may come
        // after `prepared`.
        let (emitter, status) = (self.emitter.clone(), self.status.clone());
        self.handlers
            .push(stream.connect_invalidate_size(move |stream| {
                if let Some(stream) = stream.downcast_ref::<gtk::MediaFile>() {
                    loaded(stream, &emitter, &status);
                }
            }));
        let emitter = self.emitter.clone();
        self.handlers
            .push(stream.connect_ended_notify(move |stream| {
                if stream.is_ended() {
                    emitter.emit(EventKind::End, || EventPayload::None);
                }
            }));
        let (emitter, status) = (self.emitter.clone(), self.status.clone());
        let name = source.to_owned();
        self.handlers
            .push(stream.connect_error_notify(move |stream| {
                let Some(err) = stream.error() else { return };
                if status.failed.replace(true) {
                    return;
                }
                // Nothing plays: no progress, and the app hears it stopped.
                stream.set_playing(false);
                let message = media_error(err.message());
                log::warn!(target: "js", "video {name}: {message}");
                status.set_buffering(&emitter, false);
                emitter.emit(EventKind::Error, || error(message));
            }));
        self.stream = Some(stream);
    }

    /// Stops and drops the stream, or keeps it paused where dropping it would
    /// stop the window drawing.
    fn close(&mut self) {
        self.clear_poster();
        let handlers = std::mem::take(&mut self.handlers);
        let Some(stream) = self.stream.take() else {
            return;
        };
        stream.set_playing(false);
        for handler in handlers {
            stream.disconnect(handler);
        }
        if closing_ends_gtk_egl() {
            std::mem::forget(stream);
        } else {
            stream.clear();
        }
    }

    /// Shows the stream with or without GTK's controls.
    fn show(&mut self, view: &NshView, controls: bool) {
        if let Some(old) = self.widget.take() {
            view.remove_native(&old);
        }
        let media: gtk::Widget = if controls {
            let video = gtk::Video::new();
            // nsh drives playback (`paused`), not the widget.
            video.set_autoplay(false);
            video.set_media_stream(self.stream.as_ref());
            video.upcast()
        } else {
            let picture = gtk::Picture::new();
            picture.set_can_shrink(true);
            picture.set_paintable(self.stream.as_ref());
            // Touches go to the view (presses, gestures).
            picture.set_can_target(false);
            picture.upcast()
        };
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&media));
        if let Some(poster) = &self.poster {
            overlay.add_overlay(poster);
        }
        let widget = overlay.upcast();
        fill(view, &widget);
        self.media = Some(media);
        self.widget = Some(widget);
    }

    /// Shows `source` (an image) over the video until its first frame.
    fn load_poster(&mut self, surface: &Rc<Surface>, source: Option<&str>, mode: ResizeMode) {
        let Some(source) = source else { return };
        // The first frame is there: it replaces the poster.
        if self.status.loaded.get() {
            return;
        }
        let picture = gtk::Picture::new();
        picture.set_can_shrink(true);
        picture.set_can_target(false);
        picture.set_content_fit(fit(mode));
        if let Some(overlay) = self
            .widget
            .as_ref()
            .and_then(|widget| widget.downcast_ref::<gtk::Overlay>())
        {
            overlay.add_overlay(&picture);
        }
        self.poster = Some(picture.clone());
        *self.status.poster.borrow_mut() = Some(picture.clone());
        let scale = surface.root.scale_factor() as f64;
        let name = source.to_owned();
        crate::image::load_bitmap(surface, source, scale, move |result| match result {
            Ok((texture, _)) => picture.set_paintable(Some(&texture)),
            Err(message) => log::warn!("video poster {name}: {message}"),
        });
    }

    /// Removes the poster, if one shows.
    fn clear_poster(&mut self) {
        self.status.poster.take();
        if let Some(poster) = self.poster.take() {
            if let Some(overlay) = self
                .widget
                .as_ref()
                .and_then(|widget| widget.downcast_ref::<gtk::Overlay>())
            {
                overlay.remove_overlay(&poster);
            }
            if poster.parent().is_some() {
                poster.unparent();
            }
        }
    }

    /// Reports `onProgress` every `interval_ms` while playing.
    fn observe(&mut self, interval_ms: f32) {
        if let Some(id) = self.progress.take() {
            id.remove();
        }
        let Some(stream) = self.stream.as_ref().map(|s| s.downgrade()) else {
            return;
        };
        let emitter = self.emitter.clone();
        let interval = Duration::from_millis(interval_ms.max(16.0) as u64);
        self.progress = Some(glib::timeout_add_local(interval, move || {
            if let Some(stream) = stream.upgrade()
                && stream.is_playing()
                && stream.is_prepared()
            {
                emitter.emit(EventKind::Progress, || {
                    EventPayload::Map(vec![
                        ("currentTime", seconds(stream.timestamp())),
                        ("duration", seconds(stream.duration())),
                    ])
                });
            }
            glib::ControlFlow::Continue
        }));
    }

    fn seek(&self, seconds: f64) {
        let Some(stream) = &self.stream else { return };
        if !self.status.loaded.get() {
            // It can seek only once it is prepared (`loaded`).
            self.status.seek_to.set(Some(seconds));
        } else if stream.is_seekable() {
            stream.seek(micros(seconds));
            // A stream that ended stopped playing: a seek on one the app
            // has not paused plays it on from there, as the other
            // platforms do.
            if self.status.playing.get() && !stream.is_playing() && !self.status.failed.get() {
                stream.set_playing(true);
            }
        }
    }

    fn capture_frame(&self, request: &str, time: Option<f64>) {
        let emit_err = |msg: &str| {
            let req = request.to_owned();
            let msg = msg.to_owned();
            self.emitter.emit(EventKind::FrameCapture, || {
                EventPayload::Map(vec![
                    ("request", PayloadValue::Str(req)),
                    ("error", PayloadValue::Str(msg)),
                ])
            });
        };
        let Some(stream) = &self.stream else {
            emit_err("video player is not ready");
            return;
        };
        let _ = time;
        let paintable = stream.current_image();
        let w = paintable.intrinsic_width().max(stream.intrinsic_width());
        let h = paintable.intrinsic_height().max(stream.intrinsic_height());
        if w <= 0 || h <= 0 {
            emit_err("no decoded video frame available yet");
            return;
        }
        let texture = if let Some(tex) = paintable.downcast_ref::<gtk::gdk::Texture>() {
            Some(tex.clone())
        } else {
            let snapshot = gtk::Snapshot::new();
            paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
            snapshot.to_node().and_then(|node| {
                let bounds = gtk::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
                let window_renderer = self
                    .widget
                    .as_ref()
                    .and_then(|widget| widget.root())
                    .and_then(|root| root.downcast::<gtk::Window>().ok())
                    .and_then(|win| win.renderer());
                if let Some(renderer) = window_renderer {
                    Some(renderer.render_texture(&node, Some(&bounds)))
                } else {
                    let fallback = gtk::gsk::CairoRenderer::new();
                    fallback.realize(None::<&gtk::gdk::Surface>).ok().map(|()| {
                        let tex = fallback.render_texture(&node, Some(&bounds));
                        fallback.unrealize();
                        tex
                    })
                }
            })
        };
        let Some(texture) = texture else {
            emit_err("failed to render video frame texture");
            return;
        };
        let png = texture.save_to_png_bytes();
        let uri = nsh_core::platform::clipboard::data_uri("image/png", &png);
        let req = request.to_owned();
        self.emitter.emit(EventKind::FrameCapture, || {
            EventPayload::Map(vec![
                ("request", PayloadValue::Str(req)),
                ("uri", PayloadValue::Str(uri)),
                ("width", PayloadValue::Number(f64::from(w))),
                ("height", PayloadValue::Number(f64::from(h))),
            ])
        });
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        if let Some(id) = self.progress.take() {
            id.remove();
        }
        // A removal animation may keep the view on screen a little longer:
        // it shows the last frame, without the stream.
        if let Some(picture) = self
            .media
            .as_ref()
            .and_then(|w| w.downcast_ref::<gtk::Picture>())
        {
            let still = picture.paintable().map(|p| p.current_image());
            picture.set_paintable(still.as_ref());
        }
        self.close();
    }
}

/// Reports the load once the stream is prepared and its size is known.
fn loaded(stream: &gtk::MediaFile, emitter: &Emitter, status: &Status) {
    // A stream that failed (GStreamer prepares one with no streams when it
    // has no plug-in for them) never loads.
    if status.loaded.get() || status.failed.get() || !stream.is_prepared() {
        return;
    }
    if !stream.has_video() && !stream.has_audio() {
        return;
    }
    let (width, height) = (stream.intrinsic_width(), stream.intrinsic_height());
    if stream.has_video() && width <= 0 {
        return;
    }
    status.loaded.set(true);
    if let Some(poster) = status.poster.take() {
        poster.set_visible(false);
    }
    // A seek and playing asked for before the pipeline was ready.
    if let Some(seconds) = status.seek_to.take()
        && stream.is_seekable()
    {
        stream.seek(micros(seconds));
    }
    if status.playing.get() && !stream.is_playing() {
        stream.set_playing(true);
    }
    status.set_buffering(emitter, false);
    emitter.emit(EventKind::Load, || {
        EventPayload::Map(vec![
            ("duration", seconds(stream.duration())),
            ("width", PayloadValue::Number(width as f64)),
            ("height", PayloadValue::Number(height as f64)),
        ])
    });
}

/// A time to seek to, in GTK's microseconds.
fn micros(seconds: f64) -> i64 {
    (seconds.max(0.0) * 1e6) as i64
}

/// GTK's microseconds as seconds.
fn seconds(us: i64) -> PayloadValue {
    PayloadValue::Number(us as f64 / 1e6)
}

/// What GStreamer's error says, for apps: its first line without the
/// element path (GstPlay puts the debug details on further lines), and a
/// hint when a plug-in is missing.
fn media_error(message: &str) -> String {
    let line = message.lines().next().unwrap_or(message).trim();
    let line = match line.strip_prefix("Error from element ") {
        Some(rest) => rest.split_once(": ").map_or(rest, |(_, m)| m),
        None => line,
    };
    if message.contains("missing a plug-in") || message.contains("No suitable plugins") {
        return format!(
            "{line} No installed GStreamer plug-in can play this format \
             (H.264 / AAC need gst-libav or gst-plugins-ugly / -bad)."
        );
    }
    line.to_owned()
}

fn error(message: String) -> EventPayload {
    EventPayload::Map(vec![("message", PayloadValue::Str(message))])
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use nsh_core::{EventMask, MountItem, ROOT_ID, tailwind::state};

    use super::*;
    use crate::gtk_test::{apply, frame, run, show, surface, view, wait_until};

    #[test]
    fn gtk_marks_its_egl_display_foreign_from_4_24_2() {
        assert!(!gtk_marks_egl_foreign((4, 14, 5)));
        assert!(!gtk_marks_egl_foreign((4, 24, 1)));
        assert!(gtk_marks_egl_foreign((4, 24, 2)));
        assert!(gtk_marks_egl_foreign((4, 25, 0)));
        assert!(gtk_marks_egl_foreign((5, 0, 0)));
    }

    #[test]
    fn locates_sources() {
        let dir = AssetBase::Directory("/app/assets".into());
        let http = AssetBase::Http("http://10.0.0.2:8790/assets/".into());
        assert_eq!(
            locate("asset:/clips/a.mp4", Some(&dir)),
            Some(Location::Path("/app/assets/clips/a.mp4".into()))
        );
        assert_eq!(
            locate("asset:/a.mp4", Some(&http)),
            Some(Location::Uri("http://10.0.0.2:8790/assets/a.mp4".into()))
        );
        assert_eq!(locate("asset:/a.mp4", None), None);
        assert_eq!(
            locate("https://example.com/a.mp4", None),
            Some(Location::Uri("https://example.com/a.mp4".into()))
        );
        assert_eq!(
            locate("/home/me/a.mp4", None),
            Some(Location::Path("/home/me/a.mp4".into()))
        );
        assert_eq!(locate("", None), None);
    }

    #[test]
    fn words_media_errors() {
        let gst = "Error from element /GstPlayBin3:playbin3/GstDecodebin3:decodebin3-0: \
                   Your GStreamer installation is missing a plug-in.\n\
                   Your GStreamer installation is missing a plug-in.\n\
                   ../gstdecodebin3.c(3258): mq_slot_check_reconfiguration (): /GstPlayBin3\n\
                   No suitable plugins found";
        let message = media_error(gst);
        assert!(message.starts_with("Your GStreamer installation is missing a plug-in. No"));
        assert!(!message.contains('\n'));
        assert_eq!(media_error("Resource not found."), "Resource not found.");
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

    thread_local! {
        /// Each Focus a native view reported, by node, in order.
        static REPORTED: RefCell<Vec<NodeId>> = const { RefCell::new(Vec::new()) };
    }

    /// `record_focus` reported the focus of `view`.
    pub(super) fn reported(view: &NshView) {
        REPORTED.with(|reported| reported.borrow_mut().push(view.id()));
    }

    /// How many times `id` reported its focus since the test began.
    fn reports(id: NodeId) -> usize {
        REPORTED.with(|reported| reported.borrow().iter().filter(|r| **r == id).count())
    }

    /// A view hosting a widget of its own (`ViewKind::Native`: a web view,
    /// a video, a component) as 2, and a stop that takes presses as 3. The
    /// hosted widget is an entry: it takes the focus as WebKit's page does.
    fn hosting(surface: &Rc<Surface>) -> (NshView, gtk::Entry) {
        let mut items = Vec::new();
        for (id, kind, y) in [(2, ViewKind::Native, 0.0), (3, ViewKind::View, 40.0)] {
            items.extend([
                MountItem::Create { id, kind },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
                MountItem::Frame {
                    id,
                    frame: frame(0.0, y, 100.0, 30.0),
                },
            ]);
        }
        let mut events = EventMask::default();
        events.set(EventKind::Press, true);
        items.push(MountItem::Events { id: 3, events });
        apply(surface, &items);
        let host = view(surface, 2);
        let entry = gtk::Entry::new();
        host.set_native(&entry, frame(0.0, 0.0, 100.0, 30.0));
        (host, entry)
    }

    /// The focus coming into a hosted widget without NSH asking (WebKit
    /// focusing a page pressed into) is the hosting view's: it is focused
    /// (`FOCUSED`, with `onFocusIn`), and no longer once the focus goes to
    /// another view (`onFocusOut`).
    #[test]
    fn a_focus_inside_a_hosted_widget_is_its_views() {
        run(|| {
            let surface = surface();
            let (host, entry) = hosting(&surface);
            let window = show(&surface);
            let other = view(&surface, 3);
            assert!(wait_until(|| entry.is_mapped() && other.is_mapped()));
            entry.grab_focus();
            let focused = wait_until(|| host.state().states & state::FOCUSED != 0);
            apply(
                &surface,
                &[MountItem::Command {
                    id: 3,
                    command: Command::Focus,
                }],
            );
            let moved = wait_until(|| other.is_focus());
            let left = wait_until(|| host.state().states & state::FOCUSED == 0);
            window.destroy();
            assert!(
                focused,
                "the hosting view was not told of the focus inside it"
            );
            assert!(moved, "the other view did not take the focus");
            assert!(left, "the hosting view kept the focus it lost");
        });
    }

    /// Five seconds of silence as a WAV file (GTK plays one without a
    /// codec's plug-in), named for the test that writes it.
    fn silence(test: &str) -> std::path::PathBuf {
        let (rate, seconds) = (8000u32, 5);
        let data = rate * seconds;
        let mut wav = Vec::from(*b"RIFF");
        wav.extend_from_slice(&(36 + data).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        // PCM, mono.
        wav.extend_from_slice(&[1, 0, 1, 0]);
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        // One byte a frame, eight bits a sample: 128 is silence.
        wav.extend_from_slice(&[1, 0, 8, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data.to_le_bytes());
        wav.resize(wav.len() + data as usize, 128);
        let path = std::env::temp_dir().join(format!("nsh-{test}-{}.wav", std::process::id()));
        std::fs::write(&path, wav).expect("the clip is written");
        path
    }

    /// A paused video of `source` as node 2, and `seeks` in the same batch.
    fn video(source: &std::path::Path, seeks: &[f64]) -> Vec<MountItem> {
        let props = VideoProps {
            source: Some(source.to_string_lossy().into()),
            paused: true,
            ..Default::default()
        };
        let mut items = vec![MountItem::NativeProps {
            id: 2,
            props: NativeProps::Video(Box::new(props)),
        }];
        items.extend(seeks.iter().map(|seconds| MountItem::Command {
            id: 2,
            command: Command::Seek(*seconds),
        }));
        items
    }

    /// The time node 2's video stands at once it is loaded and done seeking,
    /// in seconds.
    fn stands_at(surface: &Surface) -> f64 {
        let (stream, status) = match surface.native.hosts.borrow().get(&2) {
            Some(Host::Video(video)) => (
                video.stream.clone().expect("a stream"),
                video.status.clone(),
            ),
            _ => panic!("node 2 is no video"),
        };
        assert!(
            wait_until(|| status.loaded.get() && !stream.is_seeking()),
            "the clip did not load: {:?}",
            stream.error()
        );
        stream.timestamp() as f64 / 1e6
    }

    /// `src` and `seek()` in one turn: the video is not prepared yet, and
    /// starts at the last time sought once it is.
    #[test]
    fn a_seek_before_the_load_is_done_with_it() {
        run(|| {
            let clip = silence("early-seek");
            let surface = surface();
            apply(
                &surface,
                &[MountItem::Create {
                    id: 2,
                    kind: ViewKind::Video,
                }],
            );
            apply(&surface, &video(&clip, &[4.0, 3.0]));
            let at = stands_at(&surface);
            let _ = std::fs::remove_file(clip);
            assert!((at - 3.0).abs() < 0.1, "the video stands at {at} s");
        });
    }

    /// A seek is for the source it was asked of, loaded or not.
    #[test]
    fn a_seek_before_the_load_goes_with_its_source() {
        run(|| {
            let (first, second) = (silence("early-seek-a"), silence("early-seek-b"));
            let surface = surface();
            apply(
                &surface,
                &[MountItem::Create {
                    id: 2,
                    kind: ViewKind::Video,
                }],
            );
            apply(&surface, &video(&first, &[3.0]));
            apply(&surface, &video(&second, &[]));
            let at = stands_at(&surface);
            for clip in [first, second] {
                let _ = std::fs::remove_file(clip);
            }
            assert!(at < 0.1, "the second video stands at {at} s");
        });
    }

    /// Only a web view's, video's or component's view is told of a focus
    /// inside it: a text input's own field reports its focus itself, and
    /// any other view hosting a widget is no component.
    #[test]
    fn a_widget_in_a_view_that_is_no_host_is_not_reported() {
        run(|| {
            let surface = surface();
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 2,
                        kind: ViewKind::View,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 2,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 2,
                        frame: frame(0.0, 0.0, 100.0, 30.0),
                    },
                ],
            );
            let plain = view(&surface, 2);
            let entry = gtk::Entry::new();
            plain.set_native(&entry, frame(0.0, 0.0, 100.0, 30.0));
            let window = show(&surface);
            assert!(wait_until(|| entry.is_mapped()));
            entry.grab_focus();
            let took = wait_until(|| GtkWindowExt::focus(&window).is_some());
            // Two frames for anything to report it, which nothing should.
            let reported = wait_until(|| plain.state().states & state::FOCUSED != 0);
            window.destroy();
            assert!(took, "the entry did not take the focus");
            assert!(
                !reported,
                "a view that hosts no web view, video or component was told of a focus"
            );
        });
    }

    /// A component whose focus goes into its entry at once (`grab_focus` in
    /// [`NativeComponent::focus`]), as most do.
    struct Grabbing(gtk::Entry);

    impl NativeComponent for Grabbing {
        fn widget(&self) -> gtk::Widget {
            self.0.clone().upcast()
        }

        fn set_prop(&mut self, _name: &str, _value: Option<&JsonValue>) {}

        fn focus(&mut self, _direction: FocusDirection) -> bool {
            self.0.grab_focus()
        }
    }

    /// NSH handing a component the focus (`ref.focus()`, Tab) reports it once:
    /// the component's `grab_focus` moves the window's focus first, which its
    /// watch hears ([`super::focus_entered`]), and [`super::hand_focus`] then
    /// finds it reported. Both reported it (`Focus`, `Focus`, then one `Blur`).
    #[test]
    fn a_focus_handed_to_a_component_is_reported_once() {
        run(|| {
            REPORTED.with(|reported| reported.borrow_mut().clear());
            let surface = surface();
            let (host, entry) = hosting(&surface);
            surface.native.hosts.borrow_mut().insert(
                host.id(),
                Host::Component(Some(Box::new(Grabbing(entry.clone())))),
            );
            let window = show(&surface);
            let other = view(&surface, 3);
            assert!(wait_until(|| entry.is_mapped() && other.is_mapped()));
            let handed = super::hand_focus(&surface, &host, FocusDirection::Programmatic);
            let focused = wait_until(|| host.state().states & state::FOCUSED != 0);
            apply(
                &surface,
                &[MountItem::Command {
                    id: 3,
                    command: Command::Focus,
                }],
            );
            let left = wait_until(|| host.state().states & state::FOCUSED == 0);
            let reports = reports(host.id());
            window.destroy();
            assert!(handed, "the component did not take the focus");
            assert!(focused, "the component's view was not focused");
            assert!(left, "the component's view kept the focus it lost");
            assert_eq!(reports, 1, "the focus was reported {reports} times");
        });
    }

    /// Each window keeps its own focus: a hosted widget focused in a second
    /// window leaves the first window's host focused there, and the first
    /// window's focus cleared then blurs its host. A single record for the
    /// surface was taken by the second window's host, and the first one's
    /// blur was lost: it stayed focused.
    #[test]
    fn each_windows_hosted_focus_is_blurred_in_its_own_window() {
        run(|| {
            let surface = surface();
            let (first, first_entry) = hosting(&surface);
            // A second host, in one of the app's own windows (`window::open`).
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id: 4,
                        kind: ViewKind::Native,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: 4,
                        before: None,
                    },
                    MountItem::Frame {
                        id: 4,
                        frame: frame(0.0, 80.0, 100.0, 30.0),
                    },
                ],
            );
            let second = view(&surface, 4);
            let second_entry = gtk::Entry::new();
            second.set_native(&second_entry, frame(0.0, 0.0, 100.0, 30.0));
            second.unparent();
            let main = show(&surface);
            let app_window = gtk::Window::new();
            crate::key_focus::watch(&surface, &app_window);
            app_window.set_child(Some(&second));
            app_window.present();
            assert!(wait_until(
                || first_entry.is_mapped() && second_entry.is_mapped()
            ));
            first_entry.grab_focus();
            let first_focused = wait_until(|| first.state().states & state::FOCUSED != 0);
            second_entry.grab_focus();
            let second_focused = wait_until(|| second.state().states & state::FOCUSED != 0);
            let first_kept = first.state().states & state::FOCUSED != 0;
            GtkWindowExt::set_focus(&main, None::<&gtk::Widget>);
            let first_left = wait_until(|| first.state().states & state::FOCUSED == 0);
            let second_kept = second.state().states & state::FOCUSED != 0;
            app_window.destroy();
            main.destroy();
            assert!(first_focused, "the first host was not focused");
            assert!(second_focused, "the second host was not focused");
            assert!(
                first_kept,
                "the first window's host lost a focus its window kept"
            );
            assert!(
                first_left,
                "the first host kept the focus its window cleared"
            );
            assert!(second_kept, "the second host lost its own window's focus");
        });
    }

    #[cfg(feature = "webview")]
    thread_local! {
        static WEBVIEW_ERRORS: RefCell<Vec<(NodeId, String)>> = const { RefCell::new(Vec::new()) };
    }

    #[cfg(feature = "webview")]
    pub(super) fn record_webview_error(id: NodeId, message: &str) {
        WEBVIEW_ERRORS.with(|errors| errors.borrow_mut().push((id, message.to_owned())));
    }

    #[cfg(feature = "webview")]
    #[test]
    fn unavailable_webview_mounts_placeholder_and_emits_error() {
        run(|| {
            WEBVIEW_ERRORS.with(|errors| errors.borrow_mut().clear());
            let surface = surface();
            let id = 2;
            apply(
                &surface,
                &[
                    MountItem::Create {
                        id,
                        kind: ViewKind::WebView,
                    },
                    MountItem::Insert {
                        parent: ROOT_ID,
                        child: id,
                        before: None,
                    },
                    MountItem::Frame {
                        id,
                        frame: frame(0.0, 0.0, 200.0, 120.0),
                    },
                    MountItem::NativeProps {
                        id,
                        props: NativeProps::WebView(Box::default()),
                    },
                ],
            );
            let is_ready = matches!(
                surface.native.hosts.borrow().get(&id),
                Some(Host::Web(WebSlot::Ready(_)))
            );
            if is_ready {
                eprintln!("WebKitGTK runtime available: skipping unavailable fallback assertion");
                return;
            }
            assert!(matches!(
                surface.native.hosts.borrow().get(&id),
                Some(Host::Web(WebSlot::Unavailable(msg))) if !msg.is_empty()
            ));
            assert!(!surface.native.has_pages());
            assert!(
                !view(&surface, id).state().natives.is_empty(),
                "placeholder label must be mounted when WebKitGTK is unavailable"
            );
            apply(
                &surface,
                &[
                    MountItem::Command {
                        id,
                        command: Command::Reload,
                    },
                    MountItem::Command {
                        id,
                        command: Command::Load(
                            nsh_core::WebLoad::new("https://example.com", Vec::new()).unwrap(),
                        ),
                    },
                ],
            );
            let errors = WEBVIEW_ERRORS.with(|e| e.borrow().clone());
            assert_eq!(
                errors.len(),
                3,
                "initial mount, Reload, and Load must each emit EventKind::Error: {errors:?}"
            );
            assert!(
                errors
                    .iter()
                    .all(|(node, msg)| *node == id && !msg.is_empty())
            );
        });
    }
}
