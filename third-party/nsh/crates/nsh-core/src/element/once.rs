//! Components that run once ([`super::Component::view`]): their instance
//! and their [`Scope`].
//!
//! The instance makes the component's view once, under an owner of its
//! own, with its props held in signals: a prop from JS (or a parent's
//! binding) updates what read it. A region that makes the element again
//! makes a new instance, as TSX does. The core mounts
//! the view with its bindings and never asks for it again. The creating
//! Rust render run's cleanup or releasing the host disposes the owner,
//! and with it everything the component made.

use std::{any::Any, marker::PhantomData};

use super::{
    AnyValue, Component, Event, IntoElement, JsResult, MethodCall, Owner, PropError, Props,
    builder::{AnyEvent, ElNode},
    component::{Above, Seen},
    reactive::ContextMark,
};
use crate::NodeId;

/// What a component that runs once has of its own: it emits its events
/// (TS: calling an `on…` prop). `Copy`: closures capture it as it is.
pub struct Scope<E> {
    host: NodeId,
    _event: PhantomData<fn(E)>,
}

impl<E> Clone for Scope<E> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<E> Copy for Scope<E> {}

impl<E> std::fmt::Debug for Scope<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Scope({})", self.host)
    }
}

impl<E> Scope<E> {
    /// The node hosting the component.
    #[doc(hidden)]
    pub fn __host(&self) -> NodeId {
        self.host
    }

    /// Whether at least one handler is registered for any of this
    /// component's events (by a Rust `.on_(…)` builder or a TSX `on…`
    /// prop): whole event type, not one variant — a host hearing only
    /// `onChangeEnd`, say, still counts. Check it once when a gesture's
    /// per-frame reporting starts, so hosts with no readout pay nothing
    /// for it: geometry inside the component follows either way, only
    /// the reporting is skipped.
    pub fn has_listeners(&self) -> bool {
        super::reactive::has_listeners(self.host)
    }
}

impl<E: Event> Scope<E> {
    /// Sends `event` to the app (its `on<Event>` handler), or to the
    /// component whose view has this one.
    pub fn emit(&self, event: E) {
        super::reactive::emit(self.host, Box::new(event));
    }

    /// Makes `api` what the component's ref does in JS (its methods) for as
    /// long as the view lives; the component names it in its spec
    /// (`#[component(methods = StepperApi)]`).
    pub fn methods(&self, api: impl super::Api) {
        super::reactive::register_api(self.host, api);
    }

    /// The edges system UI or a header covers where the component is: its
    /// screen's (below the header) or modal's, else the safe area (TS:
    /// `safeAreaInsets()`). Reading subscribes.
    pub fn insets(&self) -> crate::EdgeInsets {
        super::insets_of(self.host)
    }
}

impl super::Input {
    /// The rich editor's input sink handles text itself and forwards files
    /// to the app. Only the native input supplies the URLs for a grant.
    #[doc(hidden)]
    pub fn __forward_paste<E: Event>(
        self,
        scope: Scope<E>,
        handle: impl Fn(&crate::PasteEvent) -> Option<E> + 'static,
    ) -> Self {
        self.__on_paste_forward(scope, move |paste, emit| {
            if let Some(event) = handle(paste) {
                emit(event);
            }
        })
    }

    /// Reports a native paste through `scope`, granting `paste.uris` to a
    /// listening JS runtime only if conversion succeeds, while letting the
    /// component choose when the event is emitted relative to its own edit.
    #[doc(hidden)]
    pub fn __on_paste_forward<E: Event>(
        self,
        scope: Scope<E>,
        handle: impl Fn(&crate::PasteEvent, &dyn Fn(E)) + 'static,
    ) -> Self {
        self.on_paste(move |paste: &crate::PasteEvent| {
            handle(paste, &|event| {
                if paste.uris.is_empty() {
                    scope.emit(event);
                } else {
                    let event = FilePasteEvent {
                        event,
                        uris: paste.uris.clone(),
                    };
                    super::reactive::emit(scope.host, Box::new(event));
                }
            });
        })
    }
}

/// Rust listeners receive the original typed event. Only conversion for a
/// listening JS runtime records the native paste there.
struct FilePasteEvent<E> {
    event: E,
    uris: Vec<String>,
}

impl<E: Event> super::EventToJs for FilePasteEvent<E> {
    fn name(&self) -> &'static str {
        self.event.name()
    }

    fn data_js<'a>(&self, host: &'a dyn super::JsHost) -> Result<super::JsOwned<'a>, PropError> {
        // A failed conversion leaves the listener without a payload or a grant.
        let data = self.event.data_js(host)?;
        crate::runtime::grant_user_files(&host.system().locals, &self.uris);
        Ok(data)
    }
}

impl<E: Event> AnyEvent for FilePasteEvent<E> {
    fn as_any(&self) -> &dyn Any {
        &self.event
    }
}

/// The instance of a component that runs once.
pub(crate) struct OnceInstance<C: Component> {
    /// The props: as set before the view is made, held afterwards.
    props: C::Props,
    /// What does not depend on the component: one copy of its code for
    /// all of them.
    state: OnceState,
    _component: PhantomData<fn() -> C>,
}

/// The part of a [`OnceInstance`] that does not depend on its component:
/// the owners and the node, and what is done with them.
struct OnceState {
    /// What owns the props' own signals, made with the instance: they hold
    /// the values JS and parents give for as long as the instance lives.
    initial: Option<Owner>,
    /// The component's owner, once its view is made.
    owner: Option<Owner>,
    /// Its placement context, adopted when another component receives it.
    parent: Owner,
    /// The run that created it; detached for externally managed JS hosts.
    lifetime: Owner,
    /// For a JS host: what its view cannot outlive ([`Above::keeper`]).
    keeper: Owner,
    /// [`Self::keeper`] keeps all the context the view is made in
    /// ([`Above::keeps_all`]).
    keeps_all: bool,
    /// The context its view was made in, before what the view provides.
    given: ContextMark,
    /// For a JS host: where it is placed ([`Above::place`]), and what it saw
    /// there when its view was made.
    place: Owner,
    seen: Seen,
    /// Where a Rust element of it was built: its view reads what that code
    /// sees and [`Self::parent`] does not.
    caller: Owner,
    host: NodeId,
}

impl<C: Component> OnceInstance<C> {
    pub(crate) fn new() -> Self {
        let (initial, props) = super::create_root(C::Props::initial);
        Self {
            props,
            state: OnceState {
                initial: Some(initial),
                owner: None,
                parent: Owner::detached(),
                lifetime: Owner::detached(),
                keeper: Owner::detached(),
                keeps_all: true,
                given: ContextMark::default(),
                place: Owner::detached(),
                seen: Seen::default(),
                caller: Owner::detached(),
                host: 0,
            },
            _component: PhantomData,
        }
    }
}

impl OnceState {
    /// Runs `f` under the props' owner while it lives.
    fn with_initial(&self, f: &mut dyn FnMut()) {
        match self.initial {
            Some(initial) => initial.run(f),
            None => f(),
        }
    }

    /// Makes the view with `make` (given the host), once, under an owner
    /// of its own that goes with the creating run (for JS's, with the view
    /// it is placed in).
    #[inline(never)]
    fn view(&mut self, make: &mut dyn FnMut(NodeId) -> ElNode) -> ElNode {
        if self.owner.is_some() {
            log::error!(target: "js", "a component's view was asked for again");
            return ElNode::empty_view();
        }
        let host = self.host;
        let caller = self.caller;
        let by_js = self.lifetime == Owner::detached();
        let mut given = ContextMark::default();
        let (owner, node) = self.parent.run(|| {
            super::create_root(|| {
                if by_js {
                    super::reactive::report_end(host);
                }
                given = Owner::current().context_mark();
                super::reactive::provide_context_from(caller);
                make(host)
            })
        });
        self.given = given;
        // Placement can adopt another context, but the creating run owns its
        // lifetime: the view goes with the run, before what the run made
        // (state its view may read), as a component a run makes goes in
        // Solid.
        if !by_js {
            if self.lifetime.is_live() {
                owner.dispose_with(self.lifetime);
            } else {
                owner.dispose();
            }
        } else {
            // JS made it, and releases its node when the garbage collector
            // finalizes it: maybe after the one of a component above it (the
            // web's collector keeps no order). Its view reads the context
            // that one provides, so it goes with that one's view, before
            // what that view made; JS may keep it and place it again, where
            // its view is made again ([`Self::renew`]). One that provides
            // nothing ends nothing: its view goes on where JS moves it.
            owner.dispose_with(self.keeper);
            self.watch_place(owner);
        }
        self.owner = Some(owner);
        node
    }

    fn cleanup(&mut self) {
        for owner in [self.owner.take(), self.initial.take()]
            .into_iter()
            .flatten()
        {
            owner.dispose();
        }
    }

    /// `view` may outlive what it is placed in when that provides nothing:
    /// the core looks at it again once that went ([`Self::moved`]). Not so
    /// in a list cell's row, which is made again in place.
    fn watch_place(&self, view: Owner) {
        if self.keeps_all && self.place != self.keeper {
            super::reactive::report_displaced(self.host, view, self.place);
        }
    }

    fn moved(&mut self, above: Above) {
        let Some(view) = self.owner else { return };
        if above.seen() == self.seen {
            self.place = above.place;
            self.watch_place(view);
        } else {
            view.dispose();
        }
    }

    fn renew(&mut self) {
        if let Some(owner) = self.owner.take() {
            owner.dispose();
        }
        self.parent = Owner::detached();
        self.keeper = Owner::detached();
        self.keeps_all = true;
        self.place = Owner::detached();
        self.seen = Seen::default();
    }

    fn adopt(&mut self, above: Above) {
        let parent = above.owner;
        if self.owner.is_some() || !parent.is_live() {
            return;
        }
        self.keeper = above.keeper;
        self.place = above.place;
        self.seen = above.seen();
        self.enter(parent);
        self.keeps_all = above.keeps_all && self.parent.context_mark() == parent.context_mark();
    }

    /// Its view is made under `parent`, or where it was built when that is
    /// under `parent`.
    fn enter(&mut self, parent: Owner) {
        // Preserve a caller's more specific scope (including error boundaries)
        // when it is already under the placement owner. Otherwise the child
        // belongs under the provider where its receiving component placed it.
        let mut at = Some(self.parent);
        while let Some(owner) = at {
            if owner == parent {
                return;
            }
            at = owner.parent();
        }
        self.parent = parent;
    }

    fn above_content(&self, owner: Owner) -> Above {
        // JS keeps the content, and may place it elsewhere once this view is
        // gone. It goes with this view only when it may read what this view
        // provides, or what the run that made the view did.
        if self.keeps_all && owner.context_mark() == self.given {
            Above {
                keeper: self.keeper,
                keeps_all: true,
                ..Above::new(owner, owner)
            }
        } else {
            Above::new(owner, self.owner.unwrap_or(owner))
        }
    }

    fn place(&mut self, host: NodeId, parent: Owner, caller: Owner) {
        self.host = host;
        self.parent = parent;
        self.lifetime = parent;
        // Until it is adopted: what a run provides goes with that run, and
        // JS provides nothing.
        self.keeps_all = parent == Owner::detached();
        self.caller = caller;
    }
}

impl<C: Component> super::component::AnyInstance for OnceInstance<C> {
    fn set_prop(&mut self, name: &str, value: Option<AnyValue>) -> Result<bool, PropError> {
        let props = &mut self.props;
        let mut value = Some(value);
        let mut result = Ok(false);
        self.state.with_initial(&mut || {
            if let Some(value) = value.take() {
                result = props.set(name, value);
            }
        });
        result
    }

    fn set_props(&mut self, props: &dyn Any) {
        match props.downcast_ref::<C::Props>() {
            // Before the view: the props it starts with, values in its own
            // signals.
            Some(p) if self.state.owner.is_none() => {
                let props = &mut self.props;
                self.state.with_initial(&mut || {
                    props.update_from(p);
                });
            }
            // After: a new element is a new instance (the core never
            // matches one with an old one).
            Some(_) => log::error!(
                target: "js",
                "{}: props given after its view was made",
                super::component::name_of::<C>()
            ),
            None => {}
        }
    }

    fn set_slot(&mut self, name: &'static str, filled: bool) {
        self.props
            .set_slot(name, filled.then(|| super::Slot::new(name)));
    }

    fn set_children(&mut self, present: bool) {
        self.props.set_children(super::Children::new(present));
    }

    fn cleanup(&mut self) {
        self.state.cleanup();
    }

    fn view(&mut self) -> ElNode {
        let props = &mut self.props;
        self.state.view(&mut |host| {
            let scope = Scope {
                host,
                _event: PhantomData,
            };
            let held = props.held();
            *props = held.clone();
            crate::reactive::component_body(super::reactive::Rust, || {
                C::view(held, scope).into_element().0
            })
        })
    }

    fn name(&self) -> &'static str {
        super::component::name_of::<C>()
    }

    fn call(&mut self, call: MethodCall) -> Option<JsResult> {
        super::reactive::call_api(self.state.host, call)
    }

    fn owner(&self) -> Option<Owner> {
        self.state.owner
    }

    fn failure_owner(&self) -> Owner {
        self.state.owner.unwrap_or(self.state.parent)
    }

    fn adopt(&mut self, above: Above) {
        self.state.adopt(above);
    }

    fn above_content(&self, owner: Owner) -> Above {
        self.state.above_content(owner)
    }

    fn moved(&mut self, above: Above) {
        self.state.moved(above);
    }

    fn renew(&mut self) {
        self.state.renew();
    }

    fn place(&mut self, host: NodeId, parent: Owner, caller: Owner) {
        self.state.place(host, parent, caller);
    }
}

/// An event a component that runs once emitted, for the core.
pub(crate) type Emitted = (NodeId, Box<dyn AnyEvent>);
