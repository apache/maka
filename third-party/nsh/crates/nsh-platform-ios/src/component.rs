//! Native components the embedding app registers (`nsh/native`'s
//! `nativeComponent`): a map, a player, its own views.
//!
//! The core creates a [`ViewKind::Native`](nsh_core::ViewKind::Native)
//! container (decoration, frames, touches and accessibility are its, as for
//! any view), then names the component ([`MountItem::Component`]) and sends
//! its props as JSON as they change. The mounter makes the component with
//! the factory registered under that name and fills the container with its
//! view. Components emit events and report their own size through their
//! [`ComponentContext`].
//!
//! [`MountItem::Component`]: nsh_core::MountItem::Component

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use dispatch2::{DispatchQueue, MainThreadBound};

use nsh_core::{
    EventKind, EventPayload, FocusDirection, JsonValue, NodeId, Points, Size,
    platform::{
        CONTEXT_MENU_COMPONENT, MENU_BUTTON_COMPONENT, TAB_BAR_COMPONENT, is_reserved_component,
    },
};
use nsh_engine::EngineControl;
use objc2::MainThreadMarker;
use objc2_ui_kit::UIView;

use crate::native_view::NshView;
use rustc_hash::{FxHashMap, FxHashSet};

type FileDrops = FxHashMap<Arc<str>, Arc<nsh_core::picker::FilePickRequest>>;

/// A native component made by a registered factory.
pub trait NativeComponent {
    /// Its view; it fills the container nsh lays out.
    fn view(&self) -> &UIView;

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

    /// NSH's keyboard focus landed on the component's view (only a
    /// `focusable` element is a stop): Tab reached it (`Forward`: focus its
    /// first control), Shift+Tab (`Backward`: its last), or the app, a
    /// touch or UIKit's focus engine did (`Programmatic`). Returns whether
    /// it moved the keyboard focus into a view of its own
    /// (`becomeFirstResponder` on a subview of [`Self::view`]); NSH's focus
    /// stays on the component meanwhile. By default it declines, and its
    /// view keeps the focus.
    fn focus(&mut self, direction: FocusDirection) -> bool {
        let _ = direction;
        false
    }

    /// NSH's keyboard focus left the component's view (and the views in
    /// it): Tab moved on, another view took the focus, or the element went
    /// away.
    fn blur(&mut self) {}
}

/// What a component can tell its app. Cheap to clone; usable from any
/// thread.
#[derive(Clone)]
pub struct ComponentContext {
    id: NodeId,
    control: EngineControl,
    /// The component's view in the surface ([`Self::focus_next`]).
    container: Arc<MainThreadBound<objc2::rc::Weak<NshView>>>,
}

impl std::fmt::Debug for ComponentContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComponentContext")
            .field("id", &self.id)
            .finish()
    }
}

impl ComponentContext {
    pub(crate) fn new(id: NodeId, control: &EngineControl, container: &NshView) -> Self {
        Self {
            id,
            control: control.clone(),
            container: Arc::new(MainThreadBound::new(
                objc2::rc::Weak::from(container),
                MainThreadMarker::from(container),
            )),
        }
    }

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
    /// as Tab from that view does: for a component whose own controls take
    /// Tab, once its last control passes it on.
    pub fn focus_next(&self) {
        self.focus_beside(false);
    }

    /// Moves NSH's keyboard focus to the stop before the component's view,
    /// as Shift+Tab from that view does: once its first control passes it
    /// back.
    pub fn focus_previous(&self) {
        self.focus_beside(true);
    }

    /// On the main queue's next turn: the component may call from any
    /// thread, and from its own callbacks.
    fn focus_beside(&self, backward: bool) {
        let container = self.container.clone();
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("main queue");
            let Some(view) = container.get(mtm).load() else {
                return;
            };
            if let Some(target) = view.keyboard_target() {
                crate::keyboard::tab_from(&view, &target, backward);
            }
        });
    }
}

thread_local! {
    /// How the keyboard focus moves now: Tab sets it around its move
    /// ([`moving_focus`]); anything else is the app's, a touch's or
    /// UIKit's focus engine's.
    static DIRECTION: Cell<FocusDirection> = const { Cell::new(FocusDirection::Programmatic) };
    /// The component view whose component is moving the focus into its
    /// own views ([`NativeComponent::focus`]): its resigning is no blur.
    static HANDING_IN: Cell<Option<NodeId>> = const { Cell::new(None) };
}

/// Runs `f`, a move of the keyboard focus, as one in `direction`.
pub(crate) fn moving_focus<R>(direction: FocusDirection, f: impl FnOnce() -> R) -> R {
    let was = DIRECTION.replace(direction);
    let result = f();
    DIRECTION.set(was);
    result
}

/// How the keyboard focus moves now ([`moving_focus`]).
pub(crate) fn direction() -> FocusDirection {
    DIRECTION.get()
}

/// Whether view `id` resigns the first responder to a view of its
/// component ([`NativeComponent::focus`]): it keeps NSH's focus.
pub(crate) fn handing_in(id: NodeId) -> bool {
    HANDING_IN.get() == Some(id)
}

// Components may emit from any thread (their own callbacks, queues).
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<ComponentContext>();
};

/// Makes a component for an element, given its context.
pub type ComponentFactory = Rc<dyn Fn(ComponentContext) -> Box<dyn NativeComponent>>;

/// The components registered with a surface (shared with its mounter, so
/// registrations apply to elements created from then on), NSH's own among
/// them.
#[derive(Clone)]
pub struct Components {
    factories: Rc<RefCell<FxHashMap<Arc<str>, ComponentFactory>>>,
    file_drops: Rc<RefCell<FileDrops>>,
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

impl Default for Components {
    fn default() -> Self {
        let components = Components {
            factories: Rc::default(),
            file_drops: Rc::default(),
            missing: Rc::default(),
        };
        // NSH's own: what `nsh/base`'s exports render.
        components.insert(TAB_BAR_COMPONENT, crate::system_tab_bar::factory());
        components.insert(MENU_BUTTON_COMPONENT, crate::system_menu_button::factory());
        components.insert(
            CONTEXT_MENU_COMPONENT,
            crate::system_context_menu::factory(),
        );
        components
    }
}

impl Components {
    /// Deliver drops on views with this `nativeID` as `onFileDrop.files` instead
    /// of temporary URLs. Register before mounting the view. Reject the whole
    /// drag above `limit` items; files over `max_size` deliver only metadata
    /// (`tooLarge`). Both limits are capped as for the file picker, but zero
    /// slots rejects all files. External drags report one unknown MIME per
    /// offered item on entry (capped at limit + 1 for a forbidden proposal).
    /// A failed or timed-out read delivers empty files, never a partial batch.
    pub fn register_file_drop_contents(
        &self,
        native_id: &str,
        limit: u32,
        max_size: nsh_core::ByteSize,
    ) {
        let mut request = nsh_core::picker::FilePickRequest::default().max_size(max_size.bytes());
        request.limit = limit.min(nsh_core::picker::MAX_PICKED);
        self.file_drops
            .borrow_mut()
            .insert(native_id.into(), Arc::new(request));
    }

    pub(crate) fn file_drop_limits(
        &self,
        native_id: &str,
    ) -> Option<Arc<nsh_core::picker::FilePickRequest>> {
        self.file_drops.borrow().get(native_id).cloned()
    }

    /// Registers `factory` under `name` (replacing an earlier one). Names
    /// under `nsh/` are NSH's own: registering one logs a warning and
    /// changes nothing.
    pub fn register(&self, name: &str, factory: ComponentFactory) {
        if is_reserved_component(name) {
            log::warn!("native component `{name}` is not registered: names under `nsh/` are NSH's");
            return;
        }
        self.insert(name, factory);
    }

    fn insert(&self, name: &str, factory: ComponentFactory) {
        self.factories.borrow_mut().insert(name.into(), factory);
        self.missing.borrow_mut().remove(name);
    }

    /// Makes component `name` for element `id`; `None` (logged once per
    /// name) if nothing is registered under it.
    pub(crate) fn make(
        &self,
        name: &Arc<str>,
        id: NodeId,
        control: &EngineControl,
        container: &NshView,
    ) -> Option<Box<dyn NativeComponent>> {
        let factory = self.factories.borrow().get(name).cloned();
        match factory {
            Some(factory) => Some(factory(ComponentContext::new(id, control, container))),
            None => {
                if self.missing.borrow_mut().insert(name.clone()) {
                    log::warn!(
                        target: "js",
                        "no native component is registered as `{name}`: it renders an empty view"
                    );
                }
                None
            }
        }
    }
}

/// A component element: the container nsh lays out and the component in it.
pub(crate) struct ComponentHost {
    pub(crate) container: objc2::rc::Retained<crate::native_view::NshView>,
    pub(crate) component: Option<Box<dyn NativeComponent>>,
    /// Its animated props.
    pub(crate) bound: BoundProps,
    /// The component moved NSH's keyboard focus into a view of its own
    /// ([`NativeComponent::focus`]): its container keeps `focus:` until
    /// another view takes the focus.
    pub(crate) handed: bool,
}

impl ComponentHost {
    pub(crate) fn new(container: objc2::rc::Retained<crate::native_view::NshView>) -> Self {
        ComponentHost {
            container,
            component: None,
            bound: BoundProps::default(),
            handed: false,
        }
    }

    /// Hands the component the bound props' values that changed since
    /// they were last handed over.
    pub(crate) fn push(
        &mut self,
        bindings: &[(
            nsh_core::animation::AnimationProp,
            nsh_core::animation::NodeId,
        )],
        animator: &crate::animation::Animator,
    ) {
        use nsh_core::animation::AnimatedPropValue;
        let Some(component) = self.component.as_mut() else {
            return;
        };
        self.bound
            .moved(bindings, animator, |name, value| match value {
                AnimatedPropValue::Color(argb) => component.set_animated_color(name, argb),
                AnimatedPropValue::Number(n) => component.set_animated_number(name, n),
                _ => {}
            });
    }

    /// Its bindings changed or its component is new: what is bound is
    /// handed over again.
    pub(crate) fn forget(&mut self) {
        self.bound.forget();
    }

    /// The keyboard focus came to the container (`direction`) or left it:
    /// the component hears it.
    pub(crate) fn focus_changed(&mut self, focused: bool, direction: FocusDirection) {
        let Some(component) = self.component.as_mut() else {
            return;
        };
        if focused {
            let id = self.container.id();
            let was = HANDING_IN.replace(Some(id));
            let moved = component.focus(direction);
            HANDING_IN.set(was);
            self.handed = moved && !self.container.isFirstResponder();
        } else {
            self.handed = false;
            component.blur();
        }
    }

    /// Puts `component` in the container, filling it.
    pub(crate) fn attach(&mut self, component: Box<dyn NativeComponent>) {
        let view = component.view();
        view.setFrame(self.container.bounds());
        view.setAutoresizingMask(
            objc2_ui_kit::UIViewAutoresizing::FlexibleWidth
                | objc2_ui_kit::UIViewAutoresizing::FlexibleHeight,
        );
        self.container.addSubview(view);
        self.component = Some(component);
    }
}

/// The animated props of a native component or of a GPU view's renderer
/// ([`crate::gpu`]): the names of its slots and the values last handed
/// over.
#[derive(Default)]
pub(crate) struct BoundProps {
    /// The names of its animated prop slots (`MountItem::ComponentPropSlots`).
    pub(crate) slots: Vec<Arc<str>>,
    /// Slot -> the value last handed over.
    handed: Vec<(u16, nsh_core::animation::AnimatedPropValue)>,
}

impl BoundProps {
    /// Calls `f` with the name and value of each bound prop whose value
    /// changed since it was last handed over.
    pub(crate) fn moved(
        &mut self,
        bindings: &[(
            nsh_core::animation::AnimationProp,
            nsh_core::animation::NodeId,
        )],
        animator: &crate::animation::Animator,
        mut f: impl FnMut(&str, nsh_core::animation::AnimatedPropValue),
    ) {
        use nsh_core::animation::{AnimatedPropValue, AnimationProp};
        for &(prop, node) in bindings {
            let AnimationProp::ComponentSlot(slot) = prop else {
                continue;
            };
            let Some(name) = self.slots.get(slot as usize) else {
                continue;
            };
            let value = AnimatedPropValue::from(animator.eval(node));
            match self.handed.iter_mut().find(|(s, _)| *s == slot) {
                Some((_, v)) if *v == value => continue,
                Some((_, v)) => *v = value,
                None => self.handed.push((slot, value)),
            }
            f(name, value);
        }
    }

    /// The bindings changed, or what they go to is new: what is bound is
    /// handed over again.
    pub(crate) fn forget(&mut self) {
        self.handed.clear();
    }
}
