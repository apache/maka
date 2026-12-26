//! The elements a view is made of ([`view`], [`text`], [`image`], other
//! components, slots and children).

use std::{any::Any, fmt, marker::PhantomData, rc::Rc, sync::Arc};

use super::{
    Component, ComponentSpec, Event, IntoReactive, JsValue, PropError, Reactive, SharedString,
    component::AnyInstance,
    events::{self, GestureEvent, PanEvent},
    style::{StyleRefinement, Styled, Variant},
};
use crate::{
    AccessibilityProp, AccessibilityRole, AccessibilityState, AccessibilityValue, AuxClickEvent,
    Bounds, CanDrop, ContextMenuEvent, DragEvent, DragValue, EdgeInsets, EventKind, EventPayload,
    Hsla, ImageSource, KeyCapture, KeyEvent, ListContentStyle, LiveRegion, MouseEvent, NativeProp,
    NodeId, PanActivation, PinchEvent, PointerEvents, Points, PressEvent, Prop, Size, Tag,
    TouchEvent, WheelEvent,
    geometry::{Axis, DevicePixels, Radians},
    style::Color,
};

/// A handler of `E` on an element: a closure (`move |e: &E| ..`) that
/// writes the signals it captured. It runs under the owner current when it
/// was made (the component, the run of a region or the row whose view made
/// it), so what it makes (signals, animated values, element refs, tasks) is
/// that owner's and goes with it; once that owner is disposed it no longer
/// runs, not even for an event already queued for its node.
pub struct Listener<E: ?Sized> {
    f: Rc<dyn Fn(&E)>,
    owner: super::Owner,
}

impl<E: ?Sized + 'static> Listener<E> {
    /// A listener that does nothing (the element still listens).
    pub(crate) fn noop() -> Self {
        Self::new(Rc::new(|_| {}))
    }

    fn new(f: Rc<dyn Fn(&E)>) -> Self {
        Self {
            f,
            owner: super::Owner::current_or_detached(),
        }
    }

    /// Whether both listeners belong to the same region run or component.
    pub(crate) fn same_owner(&self, other: &Self) -> bool {
        self.owner == other.owner
    }

    /// Whether this is the same installed callback (including its owner).
    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        self.same_owner(other) && Rc::ptr_eq(&self.f, &other.f)
    }

    /// Calls it with `event`, under its owner; not once that owner is
    /// disposed: the view it was made for is gone.
    pub(crate) fn call(&self, event: &E) {
        if self.owner == super::Owner::detached() {
            (self.f)(event);
        } else if self.owner.is_live() {
            self.owner.scope(|| (self.f)(event));
        }
    }

    /// A listener of `F` that runs `f` with this one's closure, under its
    /// owner.
    pub(crate) fn wrap<F: ?Sized>(self, f: impl Fn(&dyn Fn(&E), &F) + 'static) -> Listener<F> {
        let inner = self.f;
        Listener {
            f: Rc::new(move |event: &F| f(&*inner, event)),
            owner: self.owner,
        }
    }
}

impl<E: 'static> Listener<E> {
    /// This listener for events of another type, turned into `E` by `f`.
    pub fn map<F: ?Sized + 'static>(self, f: impl Fn(&F) -> E + 'static) -> Listener<F> {
        self.wrap(move |inner, event: &F| inner(&f(event)))
    }
}

/// A closure as a listener.
impl<E: ?Sized + 'static, F: Fn(&E) + 'static> From<F> for Listener<E> {
    fn from(f: F) -> Self {
        Self::new(Rc::new(f))
    }
}

/// What a listener method takes (`on_press`, `on_change`,
/// `on_event`, ...): a closure of the event, `move |text: &str| ..`; for an
/// event without data also one without arguments, `move || ..` (or
/// `move |_: &()| ..`), and so for a press, whose [`PressEvent`] such a
/// closure leaves out; or a [`Listener`]. `M` tells them apart: it is
/// inferred, never written. (One conversion could not take both closures:
/// a type may implement `Fn()` and `Fn(&())`.)
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a listener of `{E}`",
    label = "not a listener of `{E}`",
    note = "a listener is a closure `move |event: &{E}| ..` (`move || ..` for an event without data) or a `Listener<{E}>`"
)]
pub trait IntoListener<E: ?Sized, M> {
    /// As the listener.
    fn into_listener(self) -> Listener<E>;
}

/// How a closure of the event is a listener ([`IntoListener`]).
#[doc(hidden)]
pub struct OfEvent(());

/// How a closure without arguments is a listener of an event without data
/// ([`IntoListener`]).
#[doc(hidden)]
pub struct WithoutEvent(());

impl<E: ?Sized> IntoListener<E, ()> for Listener<E> {
    fn into_listener(self) -> Listener<E> {
        self
    }
}

impl<E: ?Sized + 'static, F: Fn(&E) + 'static> IntoListener<E, OfEvent> for F {
    fn into_listener(self) -> Listener<E> {
        Listener::new(Rc::new(self))
    }
}

impl<F: Fn() + 'static> IntoListener<(), WithoutEvent> for F {
    fn into_listener(self) -> Listener<()> {
        Listener::new(Rc::new(move |_: &()| self()))
    }
}

/// How a closure of `&()` is a listener of a press, which reports a
/// [`PressEvent`] ([`IntoListener`]).
#[doc(hidden)]
pub struct OfUnit(());

/// A press's listener may leave its [`PressEvent`] out: `move || ..`.
impl<F: Fn() + 'static> IntoListener<PressEvent, WithoutEvent> for F {
    fn into_listener(self) -> Listener<PressEvent> {
        Listener::new(Rc::new(move |_: &PressEvent| self()))
    }
}

/// A press's listener may leave its [`PressEvent`] out: `move |_: &()| ..`.
impl<F: Fn(&()) + 'static> IntoListener<PressEvent, OfUnit> for F {
    fn into_listener(self) -> Listener<PressEvent> {
        Listener::new(Rc::new(move |_: &PressEvent| self(&())))
    }
}

/// A listener of `()` listens to presses too, without their [`PressEvent`].
impl IntoListener<PressEvent, ()> for Listener<()> {
    fn into_listener(self) -> Listener<PressEvent> {
        self.map(|_: &PressEvent| ())
    }
}

/// A drag-entry listener may ignore the offered files, as before they were reported.
impl<F: Fn() + 'static> IntoListener<events::FileDragEvent, WithoutEvent> for F {
    fn into_listener(self) -> Listener<events::FileDragEvent> {
        Listener::new(Rc::new(move |_: &events::FileDragEvent| self()))
    }
}

/// A drag-entry listener may keep its original unit argument.
impl<F: Fn(&()) + 'static> IntoListener<events::FileDragEvent, OfUnit> for F {
    fn into_listener(self) -> Listener<events::FileDragEvent> {
        Listener::new(Rc::new(move |_: &events::FileDragEvent| self(&())))
    }
}

/// A stored unit listener may ignore a drag entry's files.
impl IntoListener<events::FileDragEvent, ()> for Listener<()> {
    fn into_listener(self) -> Listener<events::FileDragEvent> {
        self.map(|_: &events::FileDragEvent| ())
    }
}

impl<E: ?Sized> Clone for Listener<E> {
    fn clone(&self) -> Self {
        Self {
            f: self.f.clone(),
            owner: self.owner,
        }
    }
}

/// An event a component emitted, with its type erased: what JS hears of
/// it and the event, for Rust listeners.
pub(crate) trait AnyEvent: super::EventToJs {
    fn as_any(&self) -> &dyn Any;
}

impl<E: Event> super::EventToJs for E {
    fn name(&self) -> &'static str {
        Event::name(self)
    }

    fn data_js<'a>(&self, host: &'a dyn super::JsHost) -> Result<super::JsOwned<'a>, PropError> {
        Event::data_js(self, host)
    }
}

impl<E: Event> AnyEvent for E {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Rare attributes most elements leave at their defaults, allocated on first
/// non-default write.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RareAttrs {
    pub(crate) accessible: Option<bool>,
    pub(crate) fallback_image_button: Option<Arc<str>>,
    pub(crate) hint: Option<SharedString>,
    pub(crate) description: Option<SharedString>,
    pub(crate) value: Option<AccessibilityValue>,
    pub(crate) src: Option<super::ImageSrc>,
    pub(crate) inset_padding: Option<EdgeInsets>,
    pub(crate) inset_margin: Option<EdgeInsets>,
    /// A canvas's drawing.
    pub(crate) drawing: Option<Arc<crate::canvas::Drawing>>,
    /// What the ref the view put on the element names (not a prop): held
    /// while the element is, however long the ref's owner lives.
    pub(crate) element_ref: Option<super::element_ref::RefTarget>,
    /// What the component ref put on a component's element names
    /// ([`ComponentElement::component_ref`]): kept beside its element ref,
    /// as a ref in TS gives both the node and the methods; both name the
    /// component's node.
    pub(crate) component_ref: Option<super::element_ref::RefTarget>,
    /// Style properties bound to native animation nodes (held while
    /// bound).
    pub(crate) animated: Vec<(crate::StyleDecl, super::LiveNode)>,
    /// Animated nodes host props read (drags, scroll offsets), held.
    pub(crate) bound: Vec<super::LiveNode>,
    /// The view is a selectable view ([`crate::selection`]).
    pub(crate) selectable_view: bool,
    /// The text continues the one before it ([`Element::continues_text`]).
    pub(crate) continues_text: bool,
    /// Every line the selectable view shows a part of
    /// (`Element::__selection_document`).
    pub(crate) selection_document: Option<crate::selection::SelectionDocument>,
    /// The line of that document the text shows
    /// (`Element::__document_line`).
    pub(crate) document_line: Option<u32>,
    /// Its children take its position among its siblings
    /// (`Element::__pass_position`).
    pub(crate) pass_position: bool,
    /// Its `onContextMenu` yields to one around it
    /// (`Element::__context_menu_fallback`).
    pub(crate) context_menu_fallback: bool,
    /// The states it shows as its control's part
    /// ([`Interactive::project_checked`]).
    pub(crate) projected_states: u16,
    /// The `data-*` attributes it shows as a component's part, sorted
    /// ([`Interactive::project_data`]).
    pub(crate) projected_data: Vec<&'static str>,
    /// The group whose press it shows as a part
    /// ([`Interactive::project_group_active`]).
    pub(crate) projected_active: Option<&'static str>,
    /// Where a JS renderer's content goes (the element is its
    /// placeholder: [`super::Renderer::render`]).
    pub(crate) render: Option<super::renderer::RenderAt>,
    /// A window of the app's own: the dialog root it shows
    /// ([`super::desktop::window`]).
    pub(crate) window: Option<Box<crate::desktop::WindowOptions>>,
    /// What its ref was asked for before it was mounted: sent after the
    /// window opens.
    pub(crate) window_commands: Vec<crate::desktop::DesktopCommand>,
}

impl RareAttrs {
    pub(crate) fn is_empty(&self) -> bool {
        self.accessible.is_none()
            && self.fallback_image_button.is_none()
            && self.hint.is_none()
            && self.description.is_none()
            && self.value.is_none()
            && self.src.is_none()
            && self.inset_padding.is_none()
            && self.inset_margin.is_none()
            && self.drawing.is_none()
            && self.element_ref.is_none()
            && self.component_ref.is_none()
            && self.animated.is_empty()
            && self.bound.is_empty()
            && !self.selectable_view
            && !self.continues_text
            && self.selection_document.is_none()
            && self.document_line.is_none()
            && !self.pass_position
            && !self.context_menu_fallback
            && self.projected_states == 0
            && self.projected_data.is_empty()
            && self.projected_active.is_none()
            && self.render.is_none()
            && self.window.is_none()
    }

    pub(crate) fn boxed(self) -> Option<Box<Self>> {
        (!self.is_empty()).then(|| Box::new(self))
    }
}

/// The props of an element the core diffs field by field (opaque).
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct Attrs {
    pub(crate) disabled: bool,
    pub(crate) role: AccessibilityRole,
    pub(crate) state: AccessibilityState,
    /// The core's own (a tooltip's hint); apps' are the style's.
    pub(crate) pointer_events: PointerEvents,
    pub(crate) label: Option<SharedString>,
    /// An inline style (a `Style` prop), over the styles.
    pub(crate) inline: Option<std::rc::Rc<crate::StylePatch>>,
    /// Tailwind classes the app gave through a prop (a component's part),
    /// after the element's own styles.
    pub(crate) class: Option<SharedString>,
    /// The props of host elements (inputs, scroll views, ...), one per
    /// property ([`super::host`]).
    pub(crate) props: Vec<Prop>,
    pub(crate) rare: Option<Box<RareAttrs>>,
}

impl PartialEq for Attrs {
    fn eq(&self, other: &Self) -> bool {
        self.disabled == other.disabled
            && self.role == other.role
            && self.state == other.state
            && self.pointer_events == other.pointer_events
            && self.label == other.label
            && self.inline == other.inline
            && self.class == other.class
            && self.props == other.props
            && match (&self.rare, &other.rare) {
                (None, None) => true,
                (Some(a), None) => a.is_empty(),
                (None, Some(b)) => b.is_empty(),
                (Some(a), Some(b)) => a == b,
            }
    }
}

impl Attrs {
    #[inline]
    pub(crate) fn rare_mut(&mut self) -> &mut RareAttrs {
        self.rare.get_or_insert_with(Box::default)
    }

    #[inline]
    pub(crate) fn animated(&self) -> &[(crate::StyleDecl, super::LiveNode)] {
        self.rare.as_deref().map_or(&[], |r| r.animated.as_slice())
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn bound(&self) -> &[super::LiveNode] {
        self.rare.as_deref().map_or(&[], |r| r.bound.as_slice())
    }

    #[inline]
    pub(crate) fn element_ref(&self) -> Option<&super::element_ref::RefTarget> {
        self.rare.as_ref().and_then(|r| r.element_ref.as_ref())
    }

    #[inline]
    pub(crate) fn set_element_ref(&mut self, target: Option<super::element_ref::RefTarget>) {
        if target.is_some() || self.rare.is_some() {
            self.rare_mut().element_ref = target;
        }
    }

    #[inline]
    pub(crate) fn take_element_ref(&mut self) -> Option<super::element_ref::RefTarget> {
        self.rare.as_mut().and_then(|r| r.element_ref.take())
    }

    #[inline]
    pub(crate) fn component_ref(&self) -> Option<&super::element_ref::RefTarget> {
        self.rare.as_ref().and_then(|r| r.component_ref.as_ref())
    }

    #[inline]
    pub(crate) fn set_component_ref(&mut self, target: Option<super::element_ref::RefTarget>) {
        if target.is_some() || self.rare.is_some() {
            self.rare_mut().component_ref = target;
        }
    }

    #[inline]
    pub(crate) fn take_component_ref(&mut self) -> Option<super::element_ref::RefTarget> {
        self.rare.as_mut().and_then(|r| r.component_ref.take())
    }

    #[inline]
    pub(crate) fn insets(&self) -> (Option<EdgeInsets>, Option<EdgeInsets>) {
        match &self.rare {
            Some(r) => (r.inset_padding, r.inset_margin),
            None => (None, None),
        }
    }

    #[inline]
    pub(crate) fn set_insets(&mut self, insets: (Option<EdgeInsets>, Option<EdgeInsets>)) {
        if insets != (None, None) || self.rare.is_some() {
            let r = self.rare_mut();
            r.inset_padding = insets.0;
            r.inset_margin = insets.1;
        }
    }

    /// The props of the fields that differ from `old`, in a fixed order.
    pub(crate) fn changes(&self, old: &Attrs, out: &mut Vec<Prop>) {
        use AccessibilityProp as A;
        if self.disabled != old.disabled {
            out.push(Prop::Native(NativeProp::Disabled(self.disabled)));
        }
        let check_rare = self.rare.is_some() || old.rare.is_some();
        let default_rare;
        let (sr, or) = if check_rare {
            default_rare = RareAttrs::default();
            (
                self.rare.as_deref().unwrap_or(&default_rare),
                old.rare.as_deref().unwrap_or(&default_rare),
            )
        } else {
            default_rare = RareAttrs::default();
            (&default_rare, &default_rare)
        };
        if check_rare && sr.accessible != or.accessible {
            out.push(Prop::Accessibility(A::Accessible(sr.accessible)));
        }
        if self.label != old.label {
            out.push(Prop::Accessibility(A::Label(
                self.label.as_ref().map(SharedString::to_arc),
            )));
        }
        if check_rare && sr.hint != or.hint {
            out.push(Prop::Accessibility(A::Hint(
                sr.hint.as_ref().map(SharedString::to_arc),
            )));
        }
        if check_rare && sr.description != or.description {
            out.push(Prop::Accessibility(A::Description(
                sr.description.as_ref().map(SharedString::to_arc),
            )));
        }
        if self.role != old.role {
            out.push(Prop::Accessibility(A::Role(self.role)));
        }
        if self.state != old.state {
            out.push(Prop::Accessibility(A::State(self.state)));
        }
        if check_rare && sr.value != or.value {
            out.push(Prop::Accessibility(A::Value(sr.value.clone())));
        }
        if self.pointer_events != old.pointer_events {
            out.push(Prop::PointerEvents(self.pointer_events));
        }
        if check_rare {
            if sr.src != or.src {
                out.push(Prop::Source(sr.src.as_ref().map(|src| ImageSource {
                    uri: src.uri.to_arc(),
                    size: src.size.map(|(w, h)| crate::geometry::size_pt(w, h)),
                    scales: src.scales,
                    data: src.data.clone(),
                })));
            }
            if sr.inset_padding != or.inset_padding {
                out.push(Prop::InsetPadding(sr.inset_padding.unwrap_or_default()));
            }
            if sr.inset_margin != or.inset_margin {
                out.push(Prop::InsetMargin(sr.inset_margin.unwrap_or_default()));
            }
            if sr.selectable_view != or.selectable_view {
                out.push(Prop::SelectableView(sr.selectable_view));
            }
            if sr.continues_text != or.continues_text {
                out.push(Prop::ContinuesText(sr.continues_text));
            }
            if sr.selection_document != or.selection_document {
                out.push(Prop::SelectionDocument(sr.selection_document.clone()));
            }
            if sr.document_line != or.document_line {
                out.push(Prop::DocumentLine(sr.document_line));
            }
            if sr.pass_position != or.pass_position {
                out.push(Prop::PassPosition(sr.pass_position));
            }
            if sr.context_menu_fallback != or.context_menu_fallback {
                out.push(Prop::ContextMenuFallback(sr.context_menu_fallback));
            }
            if sr.projected_states != or.projected_states {
                out.push(Prop::ProjectedStates(sr.projected_states));
            }
            if sr.projected_data != or.projected_data {
                out.push(Prop::ProjectedData(sr.projected_data.as_slice().into()));
            }
            if sr.projected_active != or.projected_active {
                out.push(Prop::ProjectedActive(sr.projected_active));
            }
        }
        // Host props: the ones no longer set go back to their defaults,
        // then the new and changed ones.
        for prop in &old.props {
            if !self.props.iter().any(|p| super::host::same_kind(p, prop))
                && let Some(reset) = super::host::reset(prop)
            {
                out.push(reset);
            }
        }
        for prop in &self.props {
            if !old.props.contains(prop) {
                out.push(prop.clone());
            }
        }
    }
}

/// A nested component's props, with their type erased.
pub(crate) trait AnyProps {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn clone_box(&self) -> Box<dyn AnyProps>;
}

impl<P: Clone + 'static> AnyProps for P {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn clone_box(&self) -> Box<dyn AnyProps> {
        Box::new(self.clone())
    }
}

/// A nested component of a view.
pub(crate) struct ComponentEl {
    pub(crate) name: &'static str,
    /// Makes an instance: a component a view makes need not be registered
    /// (the registry is what JS can make by name).
    pub(crate) make: fn() -> Box<dyn AnyInstance>,
    /// Its spec (made once per type and kept by the core).
    pub(crate) spec: fn() -> ComponentSpec,
    pub(crate) props: Box<dyn AnyProps>,
    /// The handlers of its events in the view that has it, in order.
    pub(crate) on_event: Vec<Listener<dyn Any>>,
    /// Made by its registered type, not by `make` and `spec`
    /// ([`ComponentElement::by_name`]): the code of the component is only
    /// what registers it (a web runtime's side module). Its type
    /// (`component_type_id`).
    pub(crate) by_name: Option<fn() -> std::any::TypeId>,
    /// Where it was built: the component reads the context of where it is
    /// placed, then, for the types that one does not provide, this one's
    /// (whichever component places it and whenever it is made).
    pub(crate) caller: super::Owner,
}

impl Clone for ComponentEl {
    fn clone(&self) -> Self {
        Self {
            name: self.name,
            make: self.make,
            spec: self.spec,
            props: self.props.clone_box(),
            on_event: self.on_event.clone(),
            by_name: self.by_name,
            caller: self.caller,
        }
    }
}

/// Places one piece of the app's content: a JSX child, or a list row.
pub(crate) type PlaceFn = Rc<dyn Fn(Child, Position) -> AnyElement>;

/// Where a JSX child or a list row is among its siblings (what a TS row
/// knows from its index and the data's length). `Copy`: a handle of two
/// signals, so a binding that reads it (`move || at.is_last()`) runs again
/// when a list cell shows another row or the rows come and go, and the
/// cell's content stays.
#[derive(Clone, Copy)]
pub struct Position {
    index: super::reactive::Node,
    count: super::reactive::Node,
    /// The memo that writes the index and the count as the rows change (a
    /// keyed or bound list's): run before they are read, so a computation
    /// reading the rows' data and the position in the same change reads
    /// the new data at the new index, whichever of the two runs first.
    rows: Option<super::reactive::Node>,
}

impl Position {
    /// The position read from signals (or memos) of the index and the
    /// count.
    pub(crate) fn of(index: super::reactive::Node, count: super::reactive::Node) -> Self {
        Self {
            index,
            count,
            rows: None,
        }
    }

    /// [`Self::of`], synchronized with the list's row memo `rows`.
    pub(crate) fn of_rows(
        index: super::reactive::Node,
        count: super::reactive::Node,
        rows: Option<super::reactive::Node>,
    ) -> Self {
        Self { index, count, rows }
    }

    /// A position that does not change (signals of the current owner).
    pub(crate) fn fixed(index: usize, count: usize) -> Self {
        Self::of(super::signal(index).node(), super::signal(count).node())
    }

    /// Its index, subscribing the running computation.
    #[track_caller]
    pub fn index(&self) -> usize {
        if let Some(rows) = self.rows
            && rows.is_outdated()
        {
            let before = self.index.with_untracked("a position", |i: &usize| *i);
            rows.bring_up_to_date();
            // The row went, and its cell's content with it (the running
            // computation too, if it is the cell's): what it reads now is
            // dropped.
            if !self.index.is_live() {
                return before;
            }
        }
        self.index.with("a position", |i: &usize| *i)
    }

    /// How many there are, subscribing the running computation.
    #[track_caller]
    pub fn count(&self) -> usize {
        if let Some(rows) = self.rows {
            rows.bring_up_to_date();
        }
        self.count.with("a position", |n: &usize| *n)
    }

    /// The first one.
    #[track_caller]
    pub fn is_first(&self) -> bool {
        self.index() == 0
    }

    /// The last one.
    #[track_caller]
    pub fn is_last(&self) -> bool {
        self.index().checked_add(1) == Some(self.count())
    }
}

impl fmt::Debug for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (index, count) = super::untracked(|| (self.index(), self.count()));
        write!(f, "Position({index} of {count})")
    }
}

/// How a list is laid out (each set field is sent to the list); set with
/// [`super::ListLayout`]'s methods.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ListConfig {
    pub(crate) estimated: Option<f32>,
    pub(crate) columns: Option<u32>,
    pub(crate) horizontal: Option<bool>,
    pub(crate) inverted: Option<bool>,
    pub(crate) scrollbar_visible: Option<bool>,
    pub(crate) content: Option<ListContentStyle>,
    pub(crate) follow_end: Option<f32>,
    pub(crate) follow_end_animated: Option<bool>,
    pub(crate) alignment: Option<crate::ListAlignment>,
    pub(crate) viewport: Option<crate::ListViewport>,
}

impl ListConfig {
    /// The props of the fields that differ from `old`.
    pub(crate) fn changes(&self, old: &ListConfig, out: &mut Vec<Prop>) {
        if self.estimated != old.estimated {
            out.push(Prop::EstimatedItemSize(Points(
                self.estimated.unwrap_or(50.0),
            )));
        }
        if self.columns != old.columns {
            out.push(Prop::Columns(self.columns.unwrap_or(1)));
        }
        if self.horizontal != old.horizontal {
            out.push(Prop::Horizontal(self.horizontal.unwrap_or(false)));
        }
        if self.inverted != old.inverted {
            out.push(Prop::Inverted(self.inverted.unwrap_or(false)));
        }
        if self.scrollbar_visible != old.scrollbar_visible {
            out.push(Prop::Scrollbar(
                self.scrollbar_visible.unwrap_or(true).into(),
            ));
        }
        if self.content != old.content {
            out.push(Prop::ListContent(self.content.unwrap_or_default()));
        }
        if self.follow_end != old.follow_end || self.follow_end_animated != old.follow_end_animated
        {
            out.push(Prop::FollowEnd(
                self.follow_end.map(Points),
                self.follow_end_animated.unwrap_or(false),
            ));
        }
        if self.alignment != old.alignment {
            out.push(Prop::ListAlignment(self.alignment.unwrap_or_default()));
        }
        if self.viewport != old.viewport {
            out.push(Prop::ListViewport(self.viewport.unwrap_or_default()));
        }
    }
}

/// A list slot as a view places it.
#[derive(Clone)]
pub(crate) struct ListEl {
    pub(crate) name: &'static str,
    pub(crate) config: ListConfig,
    pub(crate) row: PlaceFn,
}

/// What an element is beyond its tag.
#[derive(Clone)]
pub(crate) enum ElKind {
    Plain,
    /// Where slot `name` goes (a view placing it).
    Slot(&'static str),
    /// What a view fills a nested component's slot `name` with: its
    /// children, placed as they are where the nested view places the slot.
    Fill(&'static str),
    /// What a view gives a nested component as its root's tooltip
    /// ([`ComponentElement::tooltip`]): its one child, an element of that
    /// view, which the root's node shows as a `tooltip` prop's.
    Tooltip,
    /// Where the nested view places what a view filled slot `name` with
    /// (no node of its own).
    Filled(&'static str),
    /// Where the JSX children go (a list row's content, in a row).
    Children,
    /// One JSX child (in [`ParentElement::children_each`]).
    JsChild(NodeId),
    /// Every JSX child, each placed by the function.
    EachChild(PlaceFn),
    /// The glue's list of an [`Items`] prop.
    List(Box<ListEl>),
    /// A list of the component's own rows ([`super::list`]).
    VirtualList(Box<super::virtual_list::VirtualListEl>),
    /// A piece of a text's content among its spans (a raw text node, as
    /// JS's strings in a `<text>`).
    Raw,
    Component(ComponentEl),
    /// Elements that change ([`super::dynamic`], [`super::If`],
    /// [`super::Each`]): a region of its parent's children, reconciled on
    /// its own.
    Region(super::flow::Region),
    /// A view standing in for a row of an [`super::each`] not made yet
    /// ([`crate::Op::Placeholder`]): the core calls the function once the
    /// row would show, and the row replaces it.
    RowPlaceholder(Rc<dyn Fn()>),
}

/// An element as the core expands it (opaque).
#[doc(hidden)]
#[derive(Clone)]
pub struct ElNode {
    pub(crate) tag: Tag,
    pub(crate) key: Option<SharedString>,
    /// A text's content.
    pub(crate) text: Option<SharedString>,
    pub(crate) attrs: Attrs,
    pub(crate) style: StyleRefinement,
    pub(crate) handlers: Vec<(EventKind, Listener<EventPayload>)>,
    /// Its part in the touch responder's negotiation.
    pub(crate) responder: Option<Rc<super::responder::ResponderEl>>,
    pub(crate) children: Vec<ElNode>,
    pub(crate) kind: ElKind,
    /// A text's content when it is bound (read in a binding).
    pub(crate) bound_text: Option<Rc<dyn Fn() -> SharedString>>,
    /// Bound props: each sets the fields it binds on the static ones.
    pub(crate) bound_attrs: Vec<BoundAttrs>,
    /// A list's bound layout: each sets the fields it binds.
    pub(crate) bound_list: Vec<BoundListConfig>,
}

/// A bound part of a list's layout.
#[doc(hidden)]
pub type BoundListConfig = Rc<dyn Fn(&mut ListConfig)>;

crate::static_reactive!(AccessibilityState: AccessibilityState);
crate::static_reactive!(EdgeInsets: EdgeInsets);
crate::static_reactive!(Style: Style);
crate::static_reactive!(PointerEvents: PointerEvents);
crate::static_reactive!(crate::Cursor: crate::Cursor);
crate::static_reactive!(KeyCapture: KeyCapture);

/// A bound part of an element's props.
#[derive(Clone)]
pub(crate) enum BoundAttrs {
    /// Sets the fields it binds.
    Set(Rc<dyn Fn(&mut Attrs)>),
    /// An input's text ([`Prop::Value`]). Apart from the others, as the core
    /// makes it a computation of its own: the input goes back to it when
    /// what it reads is written, not when what the element's other props
    /// read is.
    Value(Rc<dyn Fn() -> String>),
}

impl BoundAttrs {
    /// Sets on `attrs` what it gives now.
    pub(crate) fn apply(&self, attrs: &mut Attrs) {
        match self {
            Self::Set(set) => set(attrs),
            Self::Value(text) => super::host::set_in(&mut attrs.props, Prop::Value(text())),
        }
    }
}

impl ElNode {
    /// Applies `value` to the props with `apply`: now when it is static,
    /// else as a bound part.
    pub(crate) fn bind_attr<T: 'static>(
        &mut self,
        value: impl IntoReactive<T>,
        apply: impl Fn(&mut Attrs, T) + 'static,
    ) {
        match value.into_reactive() {
            Reactive::Static(v) => apply(&mut self.attrs, v),
            Reactive::Bound(f) => self
                .bound_attrs
                .push(BoundAttrs::Set(Rc::new(move |a| apply(a, f())))),
        }
    }

    /// Whether it has bound parts (text, props or styles).
    pub(crate) fn is_bound(&self) -> bool {
        self.bound_text.is_some()
            || !self.bound_attrs.is_empty()
            || self.style.is_bound()
            || !self.bound_list.is_empty()
    }

    /// The props now: the static ones with the bound parts applied (read in
    /// the running computation, which subscribes to them).
    pub(crate) fn resolved_attrs(&self) -> Attrs {
        let mut attrs = self.attrs.clone();
        for part in &self.bound_attrs {
            part.apply(&mut attrs);
        }
        attrs
    }

    /// Turns the bound parts into static ones, read once, untracked: how a
    /// nested component's element and a slot's node take them.
    pub(crate) fn resolve_once(&mut self) {
        if !self.is_bound() {
            return;
        }
        super::untracked(|| {
            if let Some(text) = self.bound_text.take() {
                self.text = Some(text());
            }
            if !self.bound_attrs.is_empty() {
                self.attrs = self.resolved_attrs();
                self.bound_attrs.clear();
            }
            if self.style.is_bound() {
                self.style = self.style.resolved();
            }
            let parts = std::mem::take(&mut self.bound_list);
            if let Some(config) = self.list_config() {
                for part in &parts {
                    part(config);
                }
            }
        });
    }

    /// A list's layout (of a list element or a virtual list).
    pub(crate) fn list_config(&mut self) -> Option<&mut ListConfig> {
        match &mut self.kind {
            ElKind::List(list) => Some(&mut list.config),
            ElKind::VirtualList(list) => Some(&mut list.config),
            _ => None,
        }
    }

    /// What a component that is not registered renders.
    pub(crate) fn empty_view() -> Self {
        Self::new(Tag::View)
    }

    pub(crate) fn new(tag: Tag) -> Self {
        Self {
            tag,
            key: None,
            text: None,
            attrs: Attrs::default(),
            style: StyleRefinement::default(),
            handlers: Vec::new(),
            responder: None,
            children: Vec::new(),
            kind: ElKind::Plain,
            bound_text: None,
            bound_attrs: Vec::new(),
            bound_list: Vec::new(),
        }
    }
}

/// Any element, its type erased.
pub struct AnyElement(pub(crate) ElNode);

/// What can be a child: elements, and strings (as texts).
pub trait IntoElement {
    /// As an element.
    fn into_element(self) -> AnyElement;
}

impl IntoElement for AnyElement {
    fn into_element(self) -> AnyElement {
        self
    }
}

impl IntoElement for SharedString {
    fn into_element(self) -> AnyElement {
        text(self).into_element()
    }
}

impl IntoElement for &'static str {
    fn into_element(self) -> AnyElement {
        text(self).into_element()
    }
}

impl IntoElement for String {
    fn into_element(self) -> AnyElement {
        text(self).into_element()
    }
}

/// What `.child(..)` takes ([`ParentElement::child`]): an element, or
/// what holds elements (an `Option`, a `Vec`, an array or an iterator of
/// them: `rows.iter().map(|r| row(r))`). `M` tells the two apart: it is
/// inferred, never written. (One blanket conversion could not take both: a
/// type may be an element and hold elements.)
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not an element",
    label = "not an element",
    note = "elements are host elements (`view()`, `text(..)`, ...), components' elements, strings, and an `Option`, a `Vec`, an array or an iterator of elements"
)]
pub trait IntoChild<M> {
    /// Adds what it is to `out`.
    #[doc(hidden)]
    fn __push_into(self, out: &mut Vec<ElNode>);
}

/// How an element is a child ([`IntoChild`]).
#[doc(hidden)]
pub struct OneChild(());

/// How what holds elements is children ([`IntoChild`]).
#[doc(hidden)]
pub struct ManyChildren(());

impl<T: IntoElement> IntoChild<OneChild> for T {
    fn __push_into(self, out: &mut Vec<ElNode>) {
        out.push(self.into_element().0);
    }
}

impl<I: IntoIterator> IntoChild<ManyChildren> for I
where
    I::Item: IntoElement,
{
    fn __push_into(self, out: &mut Vec<ElNode>) {
        out.extend(self.into_iter().map(|c| c.into_element().0));
    }
}

/// Conditional building, as GPUI's `FluentBuilder` (`gpui::prelude`): decided
/// once, as the element is made. What must follow a signal is a region
/// ([`super::when`], [`super::dynamic`]).
pub trait FluentBuilder: Sized {
    /// `then(self)` when `condition` holds.
    fn when(self, condition: bool, then: impl FnOnce(Self) -> Self) -> Self {
        if condition { then(self) } else { self }
    }

    /// `then(self, value)` when `option` has one.
    fn when_some<T>(self, option: Option<T>, then: impl FnOnce(Self, T) -> Self) -> Self {
        match option {
            Some(v) => then(self, v),
            None => self,
        }
    }

    /// `f(self)`.
    fn map(self, f: impl FnOnce(Self) -> Self) -> Self {
        f(self)
    }
}

impl<T: Element> FluentBuilder for T {}

/// An element: what every element can do. Its other abilities are the
/// traits it implements ([`Styled`], [`Accessible`], [`Interactive`],
/// [`ParentElement`]).
pub trait Element: IntoElement + Sized {
    #[doc(hidden)]
    fn node(&mut self) -> &mut ElNode;

    /// Identifies the element among its siblings when they are made again
    /// (a region's, a list cell's row; where their order changes).
    fn key(mut self, key: impl Into<SharedString>) -> Self {
        self.node().key = Some(key.into());
        self
    }

    /// Binds `opacity` to an animated value (it moves natively).
    fn bind_opacity(self, value: &impl super::Animated) -> Self {
        self.bind(crate::animation::AnimationProp::Opacity, value)
    }

    /// Binds the background color to a node of colors
    /// ([`super::AnimatedNode::interpolate_colors`]).
    fn bind_background(self, value: &impl super::Animated) -> Self {
        self.bind(crate::animation::AnimationProp::BackgroundColor, value)
    }

    /// Binds the color of every border side to a node of colors.
    fn bind_border_color(self, value: &impl super::Animated) -> Self {
        self.bind(crate::animation::AnimationProp::BorderColor, value)
    }

    /// Binds a text's color (the whole text) to a node of colors.
    fn bind_color(self, value: &impl super::Animated) -> Self {
        self.bind(crate::animation::AnimationProp::Color, value)
    }

    /// Binds `prop` (anything but a transform step or a canvas argument)
    /// to an animated value (nothing once the value's owner is gone).
    fn bind(mut self, prop: crate::animation::AnimationProp, value: &impl super::Animated) -> Self {
        if let Some(node) = value.animated_node().live() {
            let decl = crate::StyleDecl::Animated(prop, node.id());
            self.node().attrs.rare_mut().animated.push((decl, node));
        }
        self
    }

    /// A sticky view ([`super::Styled::sticky`]) sticks this animated value
    /// from the top of the scroll view's viewport, following it (below a
    /// header that moves: `header.add(8.0)`; TS: `top` set to an animated
    /// value).
    fn bind_sticky_top(self, value: &impl super::Animated) -> Self {
        self.bind(crate::animation::AnimationProp::StickyTop, value)
    }

    /// The same as [`Self::bind_sticky_top`] in a horizontal scroll view.
    fn bind_sticky_left(self, value: &impl super::Animated) -> Self {
        self.bind(crate::animation::AnimationProp::StickyLeft, value)
    }

    /// Appends a transform step driven by an animated value, after the styles'
    /// transforms.
    fn bind_transform(mut self, kind: crate::TransformKind, value: &impl super::Animated) -> Self {
        if let Some(node) = value.animated_node().live() {
            let decl = crate::StyleDecl::Transform(kind, kind.identity(), Some(node.id()));
            self.node().attrs.rare_mut().animated.push((decl, node));
        }
        self
    }

    /// Binds a motion's channels: its opacity, and its transform after the
    /// styles' transforms (translations, then rotations, then the scales,
    /// `scale` folded into `scale_x` and `scale_y`).
    fn bind_motion(self, motion: &super::Motion) -> Self {
        use crate::animation::MotionChannel::*;
        let mut this = self.bind_opacity(&motion.value(Opacity));
        for channel in [TranslateX, TranslateY, Rotate, RotateX, RotateY] {
            if let Some(kind) = channel.transform() {
                this = this.bind_transform(kind, &motion.value(channel));
            }
        }
        let scale = motion.value(Scale);
        this.bind_transform(
            crate::TransformKind::ScaleX,
            &scale.mul(&motion.value(ScaleX)),
        )
        .bind_transform(
            crate::TransformKind::ScaleY,
            &scale.mul(&motion.value(ScaleY)),
        )
    }

    /// Moves it right by an animated value (points).
    fn bind_translate_x(self, value: &impl super::Animated) -> Self {
        self.bind_transform(crate::TransformKind::TranslateX, value)
    }

    /// Moves it down by an animated value (points).
    fn bind_translate_y(self, value: &impl super::Animated) -> Self {
        self.bind_transform(crate::TransformKind::TranslateY, value)
    }

    /// Scales it by an animated value.
    fn bind_scale(self, value: &impl super::Animated) -> Self {
        self.bind_transform(crate::TransformKind::Scale, value)
    }

    /// Rotates it by an animated value (degrees, clockwise).
    fn bind_rotate(self, value: &impl super::Animated) -> Self {
        self.bind_transform(crate::TransformKind::Rotate, value)
    }

    /// Puts `handle` on this element: its commands (`focus`, `scroll_to`)
    /// go here (nothing once the ref's owner is gone).
    fn element_ref(mut self, handle: &super::ElementRef) -> Self {
        self.node().attrs.set_element_ref(handle.target());
        self
    }

    /// Padding added to the element's own (from styles): insets of system
    /// UI, a keyboard.
    fn inset_padding(mut self, insets: impl IntoReactive<EdgeInsets>) -> Self {
        self.node().bind_attr(insets, |a, insets| {
            a.rare_mut().inset_padding = Some(insets)
        });
        self
    }

    /// Margin added to the element's own.
    fn inset_margin(mut self, insets: impl IntoReactive<EdgeInsets>) -> Self {
        self.node()
            .bind_attr(insets, |a, insets| a.rare_mut().inset_margin = Some(insets));
        self
    }

    /// An inline style the app passed (a prop of type `Style`, React
    /// Native's names), over the element's styles.
    fn inline_style(mut self, style: impl IntoReactive<Style>) -> Self {
        Style::apply(self.node(), style, Variant::default(), |a, patch| {
            a.inline = patch
        });
        self
    }

    /// [`Self::inline_style`] for a style that changes with the
    /// component's own state (a popup's `popupEndingStyle` over its
    /// `popupStyle`, [`Style::then`]): the typed styles it has at any time
    /// apply, also those it has only later.
    fn state_inline_style(mut self, style: impl Fn() -> Style + 'static) -> Self {
        Style::apply_bound(
            self.node(),
            Rc::new(style),
            Variant::default(),
            true,
            |a, patch| a.inline = patch,
        );
        self
    }

    /// Makes the texts in the view select together, as a browser page's
    /// do (TSX `<View selectable>`): a selection runs from text to text,
    /// across views and `TextView`s; texts that are not selectable stay
    /// out of it ([`crate::selection`]).
    fn selectable(mut self, area: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(area, |a, area| {
            if area || a.rare.is_some() {
                a.rare_mut().selectable_view = area;
            }
        });
        self
    }

    /// The highlight of the selections of the texts and inputs in the
    /// view that set none of their own, as TSX's `selection:bg-*` class
    /// (Tailwind's `& *::selection`): the nearest view around a text that
    /// sets one decides, a text's or an input's own color wins. Android
    /// tints the selection handles of a selectable view
    /// ([`Self::selectable`]) and of an input in it too.
    fn selection_color(mut self, color: impl IntoReactive<Hsla>) -> Self {
        super::host::bind_prop(self.node(), color, |c: Hsla| {
            Prop::SelectionColor(Some(Color::from(c)))
        });
        self
    }

    /// The selection menu of this selectable view ([`Self::selectable`];
    /// TSX `contextMenu`): unset (`None`, the default) keeps each platform's
    /// own menu (Copy, Select All, Look Up, Share… on iOS 16 and later,
    /// Android's floating text actions and the desktops' secondary-click
    /// menu; the web keeps the browser's menu). Set to items, the app's menu
    /// replaces the system's entirely, with no automatic item merged in; an
    /// empty list shows no menu, for an app drawing its own bar of actions
    /// over the selection (from
    /// [`Interactive::on_text_selection_change`]'s `page_bounds`). The
    /// highlight, the handles, copying and the selection events stay. Each
    /// item's [`MenuItem::on_select`](super::desktop::MenuItem::on_select)
    /// runs when it is chosen; the selected text is the one
    /// [`Interactive::on_text_selection_change`] last reported. Plain items
    /// and separators, plus Copy / Select All roles with the system's labels
    /// and actions on the selection: other roles, submenus, shortcuts and
    /// check marks are left out. The outermost selectable view's menu is the
    /// selection's.
    ///
    /// ```ignore
    /// view()
    ///     .selectable(true)
    ///     .context_menu(vec![
    ///         MenuItem::new("Highlight").on_select(highlight),
    ///         MenuItem::new("Define").on_select(define),
    ///     ])
    ///
    /// // No native menu: the app draws its own selection bar.
    /// view().selectable(true).context_menu(Vec::new())
    /// ```
    fn context_menu(
        mut self,
        menu: impl IntoReactive<Option<Vec<super::desktop::MenuItem>>>,
    ) -> Self {
        super::host::bind_prop(self.node(), menu, |menu| {
            Prop::ContextMenu(menu.map(super::desktop::register_context_menu))
        });
        self
    }

    /// Marks a text as the continuation of the text before it in document
    /// order: a long line a component draws as several texts, one per
    /// wrapped part (`DiffView`'s soft wrap). In a selectable view
    /// ([`Self::selectable`]) a copy joins the parts with nothing between
    /// them, as the one line they are, and a double or triple click
    /// selects a word or the whole line across them
    /// ([`crate::selection::SelectionTexts::continues`]). Off by default.
    fn continues_text(mut self, continues: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(continues, |a, continues| {
            if continues || a.rare.is_some() {
                a.rare_mut().continues_text = continues;
            }
        });
        self
    }

    /// Every line a selectable view shows, when it mounts only those in
    /// view: Select All, a copy and an end that scrolled away then cover
    /// the lines no text shows. Each mounted text says which it is
    /// ([`Self::__document_line`]). Read where the view is the outermost
    /// selectable one. Internal: only the base components (`DiffView`) use
    /// it; not part of the public API.
    #[doc(hidden)]
    fn __selection_document(
        mut self,
        document: impl IntoReactive<Option<crate::selection::SelectionDocument>>,
    ) -> Self {
        self.node().bind_attr(document, |a, document| {
            if document.is_some() || a.rare.is_some() {
                a.rare_mut().selection_document = document;
            }
        });
        self
    }

    /// The line of its selectable view's document
    /// ([`Self::__selection_document`]) the text shows, by its id there.
    /// Internal: not part of the public API.
    #[doc(hidden)]
    fn __document_line(mut self, line: u32) -> Self {
        self.node().bind_attr(line, |a, line| {
            a.rare_mut().document_line = Some(line);
        });
        self
    }

    /// Hands the view's position among its siblings to its children: their
    /// `first:`, `last:`, `odd:`, `even:` and `only:` classes read the
    /// view's place, not theirs among its children. For a view that only
    /// wraps its content, as the root an [`each`](super::each) row needs
    /// around a [`dynamic`](super::dynamic): the content then styles as
    /// though it were the row. Off by default. Internal: only the base
    /// components (`TextView`) use it; not part of the public API.
    #[doc(hidden)]
    fn __pass_position(mut self, pass: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(pass, |a, pass| {
            if pass || a.rare.is_some() {
                a.rare_mut().pass_position = pass;
            }
        });
        self
    }

    /// Makes the view's `onContextMenu` a fallback: a secondary click on
    /// it goes to the nearest view around it listening to
    /// `onContextMenu`, when one does, so an app's menu wraps a component
    /// with a built-in one. Internal: only the base components (the rich
    /// editor's edit menu) use it; not part of the public API.
    #[doc(hidden)]
    fn __context_menu_fallback(mut self, fallback: bool) -> Self {
        self.node().bind_attr(fallback, |a, fallback| {
            if fallback || a.rare.is_some() {
                a.rare_mut().context_menu_fallback = fallback;
            }
        });
        self
    }

    /// What a copy of the text around the view gives in its place, when
    /// the view is inside a text (`copyText`): an inline formula's source
    /// (`$x^2$`), an emoji image's character. Selecting across the view
    /// and copying puts this where it is, as a browser copies an inline
    /// image's `alt`. Unset, the view adds nothing to the copy; a view
    /// outside a text and a nested text span (whose characters are copied
    /// themselves) ignore it. Screen readers keep reading the view's
    /// [`Accessible::label`].
    ///
    /// ```ignore
    /// text("Area is ")
    ///     .child(view().copy_text("$x^2$").child(formula))
    ///     .child(" here.")
    /// ```
    fn copy_text(mut self, text: impl IntoReactive<SharedString>) -> Self {
        super::host::bind_prop(self.node(), text, |text: SharedString| {
            Prop::CopyText(Some(text.to_arc()))
        });
        self
    }

    /// Internal (components): the view already stands clear of the
    /// software keyboard (a bottom sheet the keyboard lifts), so
    /// `env(keyboard-inset-height)` reads 0 in it and in its subtree, and
    /// content padded by it is not lifted a second time.
    #[doc(hidden)]
    fn clears_keyboard(mut self, clears: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(self.node(), clears, Prop::ClearsKeyboard);
        self
    }

    /// Tailwind classes the app passed (a prop naming the classes of one
    /// of the component's parts: `classes={{ heading: "text-2xl" }}`),
    /// after the element's own styles, as the app's `class` on a
    /// component's root is: at equal rank they win.
    fn app_class(mut self, class: impl IntoReactive<Option<SharedString>>) -> Self {
        self.node().bind_attr(class, |a, class| a.class = class);
        self
    }
}

/// An inline style: a prop typed `StyleProp<ViewStyle>` in TypeScript (an
/// object, an array of them, or nothing), decoded when JS sets it as a host
/// element's `style` is (transforms, shadow offsets, native animated
/// values included), and applied with [`Element::inline_style`]. Rust
/// makes one with the typed styles (`From<StyleRefinement>`: what a style
/// prop's setter does with its closure, `.selected_style(|s| s.bg(..))`),
/// theme colors following the appearance and bound parts their signals,
/// as in `.active(|s| ..)`; or from declarations ([`Style::from_decls`],
/// [`Style::with`]).
/// Its native animated values are node ids, valid while the style is the
/// prop's current value (JS keeps the values alive with it, as a host
/// element's `style` does); a component that keeps an older `Style`
/// beyond that may hold ids of values JS has collected.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Style(
    pub(crate) Option<std::rc::Rc<crate::StylePatch>>,
    /// The typed styles it was made of (Rust's), applied as the element's
    /// own are.
    pub(crate) StyleRefinement,
);

impl Style {
    /// A style of `decls`, applied in order; one that does not apply (a
    /// value of the wrong type or format) is left out and logged, as on a
    /// host element.
    pub fn from_decls(decls: impl IntoIterator<Item = crate::StyleDecl>) -> Self {
        let mut style = crate::Style::default();
        let mut patch = crate::StylePatch::default();
        for decl in decls {
            let key = match &decl {
                crate::StyleDecl::Set(key, _) => Some(*key),
                _ => None,
            };
            if patch.push(&mut style, decl).is_err()
                && let Some(key) = key
            {
                log::warn!("invalid value for style `{}`", key.name());
            }
        }
        Self(Some(std::rc::Rc::new(patch)), StyleRefinement::default())
    }

    /// This style with property `key` set to `value` after the rest
    /// (`Style::default().with(StyleKey::Opacity, PropertyValue::Number(0.5.into()))`).
    pub fn with(self, key: crate::StyleKey, value: crate::PropertyValue) -> Self {
        let decls = self.0.iter().flat_map(|p| p.decls().iter().cloned());
        let mut style = Self::from_decls(decls.chain([crate::StyleDecl::Set(key, value)]));
        style.1 = self.1;
        style
    }

    /// This style with `over` after it: where both set a property,
    /// `over`'s declarations and typed styles win (a state's style over a
    /// part's).
    pub fn then(&self, over: &Style) -> Self {
        if over.0.is_none() && over.1.is_empty() {
            return self.clone();
        }
        if self.0.is_none() && self.1.is_empty() {
            return over.clone();
        }
        let mut style = if self.0.is_none() {
            Self(over.0.clone(), StyleRefinement::default())
        } else if over.0.is_none() {
            Self(self.0.clone(), StyleRefinement::default())
        } else {
            Self::from_decls(self.decls().iter().chain(over.decls()).cloned())
        };
        let mut typed = self.1.clone();
        typed.extend_as(Variant::default(), over.1.clone());
        style.1 = typed;
        style
    }

    /// The color it fills its view with in no state (`backgroundColor`,
    /// Rust's `bg`), if it sets one that is no gradient and not
    /// transparent: what a part's terminal form draws its text in (a
    /// progress bar's run in its indicator's color). The typed styles'
    /// over the declarations; their bound parts are left out.
    pub fn background_color(&self) -> Option<crate::element::AdaptiveColor> {
        let typed = self.1.static_color(crate::StyleKey::BackgroundColor);
        let declared = || {
            self.decls().iter().rev().find_map(|decl| match decl {
                crate::StyleDecl::Set(
                    crate::StyleKey::BackgroundColor,
                    crate::PropertyValue::Color(color),
                ) => Some(color.map(crate::element::AdaptiveColor::from)),
                _ => None,
            })?
        };
        typed
            .or_else(declared)
            .filter(|c| *c != crate::element::AdaptiveColor::from(crate::Color::TRANSPARENT))
    }

    /// Internal (components): this style with its `maxHeight` at most
    /// `cap`. A length or a percentage of `basis` (the height its view's
    /// percentages are of) taller than `cap`, or none, gives way to `cap`;
    /// a shorter one stays. A bottom sheet the keyboard lifts keeps its
    /// top below the status bar so, whatever height the app gives it.
    #[doc(hidden)]
    pub fn max_height_at_most(&self, cap: Points, basis: Points) -> Self {
        use taffy::CompactLength;
        let declared = self.decls().iter().rev().find_map(|decl| match decl {
            crate::StyleDecl::Set(crate::StyleKey::MaxHeight, crate::PropertyValue::Lpa(v)) => {
                let raw = v.into_raw();
                Some(match raw.tag() {
                    CompactLength::LENGTH_TAG => Some(raw.value()),
                    CompactLength::PERCENT_TAG => Some(basis.0 * raw.value()),
                    _ => None,
                })
            }
            _ => None,
        });
        if declared.flatten().is_some_and(|height| height <= cap.0) {
            return self.clone();
        }
        self.clone().with(
            crate::StyleKey::MaxHeight,
            crate::PropertyValue::Lpa(taffy::LengthPercentageAuto::length(cap.0.max(0.0))),
        )
    }

    /// Its declarations, in order (not its typed styles').
    pub fn decls(&self) -> &[crate::StyleDecl] {
        self.0.as_deref().map_or(&[], crate::StylePatch::decls)
    }

    /// Whether it has typed styles (Rust's [`StyleRefinement`], static or
    /// bound): a style JS gives has none. A component that applies a style
    /// it is given after its own bound styles reads it to bind only the
    /// styles that need it ([`Element::inline_style`] of a closure binds
    /// the typed styles after the element's own).
    pub fn is_typed(&self) -> bool {
        !self.1.is_empty()
    }

    /// Applies it to `node` in `variant`: the declarations with `attr`, the
    /// typed styles as part of the node's own. A bound style adds its
    /// typed styles as a bound part only when it has some as the element
    /// is made (they are set with the element; JS's styles have none), so
    /// a style prop left unset costs what a style of declarations does.
    pub(crate) fn apply(
        node: &mut ElNode,
        style: impl IntoReactive<Style>,
        variant: Variant,
        attr: impl Fn(&mut Attrs, Option<std::rc::Rc<crate::StylePatch>>) + 'static,
    ) {
        match style.into_reactive() {
            Reactive::Static(Style(patch, typed)) => {
                attr(&mut node.attrs, patch);
                if !typed.is_empty() {
                    node.style.extend_as(variant, typed);
                }
            }
            Reactive::Bound(f) => Self::apply_bound(node, f, variant, false, attr),
        }
    }

    /// [`Style::apply`] of a bound style; `typed_later`: its typed styles
    /// are followed even when it has none as the element is made.
    pub(crate) fn apply_bound(
        node: &mut ElNode,
        f: Rc<dyn Fn() -> Style>,
        variant: Variant,
        typed_later: bool,
        attr: impl Fn(&mut Attrs, Option<std::rc::Rc<crate::StylePatch>>) + 'static,
    ) {
        let typed = typed_later || super::untracked(|| !f().1.is_empty());
        let patch = f.clone();
        node.bind_attr(move || patch().0, attr);
        if typed {
            // Resolved here: the bound parts of what it adds would not run
            // in this resolution.
            node.style
                .bind(move |s| s.extend_as(variant, f().1.resolved()));
        }
    }
}

impl From<crate::StylePatch> for Style {
    fn from(patch: crate::StylePatch) -> Self {
        Self(Some(std::rc::Rc::new(patch)), StyleRefinement::default())
    }
}

impl From<StyleRefinement> for Style {
    fn from(style: StyleRefinement) -> Self {
        Self(None, style)
    }
}

impl JsValue for Style {
    fn ts_type(_types: &mut super::TsTypes) -> String {
        "StyleProp<ViewStyle>".into()
    }

    /// Decoded as a host element's `style` is ([`super::JsHost::style`]);
    /// what it does not take is logged, as there.
    fn from_js(value: super::JsIn<'_>) -> Result<Self, PropError> {
        if value.is_nullish() {
            return Ok(Self::default());
        }
        Ok(Self::from(value.host().style(value.raw())?))
    }

    /// A style is JS's to give, not to get back.
    fn to_js<'a>(&self, _host: &'a dyn super::JsHost) -> Result<super::JsOwned<'a>, PropError> {
        Err(PropError("a style does not convert back to JS".to_owned()))
    }
}

/// The style of a component's part that shows text (a select's rows, a
/// one-time code's cells): a [`Style`] whose TypeScript type takes the text
/// styles too (`StyleProp<TextStyle>`: `color`, `fontSize`, `textAlign`),
/// which the part's texts inherit. A part that edits text takes an
/// [`InputPartStyle`]. Its setter takes
/// the typed styles' closure, as a `Style`'s does; the part applies it with
/// [`Element::inline_style`] (it is `Into<Style>`).
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct TextPartStyle(pub Style);

impl From<Style> for TextPartStyle {
    fn from(style: Style) -> Self {
        Self(style)
    }
}

impl From<StyleRefinement> for TextPartStyle {
    fn from(style: StyleRefinement) -> Self {
        Self(Style::from(style))
    }
}

impl From<TextPartStyle> for Style {
    fn from(style: TextPartStyle) -> Self {
        style.0
    }
}

impl JsValue for TextPartStyle {
    fn ts_type(_types: &mut super::TsTypes) -> String {
        "StyleProp<TextStyle>".into()
    }

    fn from_js(value: super::JsIn<'_>) -> Result<Self, PropError> {
        Style::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn super::JsHost) -> Result<super::JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

/// The style of a component's part that edits text (a number input's
/// field, a select's search field): a [`Style`] whose TypeScript type takes
/// the input styles too (`StyleProp<InputStyle>`: the text styles and
/// `placeholderColor`, `caretColor`, `selectionColor`). As
/// [`TextPartStyle`], its setter takes the typed styles' closure.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct InputPartStyle(pub Style);

impl From<Style> for InputPartStyle {
    fn from(style: Style) -> Self {
        Self(style)
    }
}

impl From<StyleRefinement> for InputPartStyle {
    fn from(style: StyleRefinement) -> Self {
        Self(Style::from(style))
    }
}

impl From<InputPartStyle> for Style {
    fn from(style: InputPartStyle) -> Self {
        style.0
    }
}

impl JsValue for InputPartStyle {
    fn ts_type(_types: &mut super::TsTypes) -> String {
        "StyleProp<InputStyle>".into()
    }

    fn from_js(value: super::JsIn<'_>) -> Result<Self, PropError> {
        Style::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn super::JsHost) -> Result<super::JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}

impl<T: Element> Styled for T {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.node().style
    }
}

/// Elements with children.
pub trait ParentElement: Element {
    /// Adds a child: an element, or the elements an `Option`, a `Vec`, an
    /// array or an iterator holds.
    fn child<M>(mut self, child: impl IntoChild<M>) -> Self {
        child.__push_into(&mut self.node().children);
        self
    }

    /// Adds children (an `Option` adds one or none).
    fn children(mut self, children: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.node()
            .children
            .extend(children.into_iter().map(|c| c.into_element().0));
        self
    }

    /// Places slot `slot` here when the app passed it, as `place` styles it
    /// (the closure gets the slot's own node).
    fn slot(mut self, slot: Option<Slot>, place: impl FnOnce(SlotElement) -> SlotElement) -> Self {
        if let Some(slot) = slot {
            let mut node = ElNode::new(Tag::View);
            node.kind = ElKind::Slot(slot.name);
            self.node().children.push(place(SlotElement(node)).0);
        }
        self
    }

    /// Places the app's JSX children here one by one: `place(child, at)`
    /// wraps each (runs again when the children change).
    fn children_each<R: IntoElement>(
        mut self,
        children: impl Into<Children>,
        place: impl Fn(Child, Position) -> R + 'static,
    ) -> Self {
        let _ = children.into();
        let mut node = ElNode::new(Tag::View);
        node.kind = ElKind::EachChild(Rc::new(move |child, at| place(child, at).into_element()));
        self.node().children.push(node);
        self
    }

    /// Places the app's virtualized list of `items` here: `config` lays
    /// the list out (size, columns, padding), `row(content, at)` wraps
    /// each row the app renders, once per cell (`at` follows the row the
    /// cell shows and the number of rows). Only rows near the viewport
    /// exist; the core recycles them.
    fn list<R: IntoElement>(
        mut self,
        items: Items,
        config: impl FnOnce(ListElement) -> ListElement,
        row: impl Fn(Child, Position) -> R + 'static,
    ) -> Self {
        let mut node = ElNode::new(Tag::List);
        node.kind = ElKind::List(Box::new(ListEl {
            name: items.name,
            config: ListConfig::default(),
            row: Rc::new(move |content, at| row(content, at).into_element()),
        }));
        self.node().children.push(config(ListElement(node)).0);
        self
    }
}

/// Elements with an accessibility description.
pub trait Accessible: Element {
    /// Whether assistive technologies see it as one element.
    fn accessible(mut self, accessible: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(accessible, |a, accessible| {
            a.rare_mut().accessible = Some(accessible)
        });
        self
    }

    /// What screen readers say.
    fn label(mut self, label: impl IntoReactive<SharedString>) -> Self {
        self.node()
            .bind_attr(label, |a, label| a.label = Some(label));
        self
    }

    /// What screen readers say, while it is set (`None`: what its
    /// content says).
    fn optional_label(mut self, label: impl IntoReactive<Option<SharedString>>) -> Self {
        self.node().bind_attr(label, |a, label| a.label = label);
        self
    }

    /// What happens when activated, for screen readers.
    fn hint(mut self, hint: impl IntoReactive<SharedString>) -> Self {
        self.node()
            .bind_attr(hint, |a, hint| a.rare_mut().hint = Some(hint));
        self
    }

    /// [`Accessible::hint`] while it is set (`None`: none), for a
    /// component that hands the app's optional hint on to its element.
    fn optional_hint(mut self, hint: impl IntoReactive<Option<SharedString>>) -> Self {
        self.node().bind_attr(hint, |a, hint| {
            if hint.is_some() || a.rare.is_some() {
                a.rare_mut().hint = hint;
            }
        });
        self
    }

    /// More about it than its name, which screen readers read after it
    /// (TS: `accessibilityDescription`; `gpui-base`'s `aria_description`):
    /// a dialog's message, what a field expects.
    fn accessibility_description(mut self, description: impl IntoReactive<SharedString>) -> Self {
        self.node().bind_attr(description, |a, description| {
            a.rare_mut().description = Some(description)
        });
        self
    }

    /// [`Accessible::accessibility_description`] while it is set (`None`:
    /// none), for a component that hands the app's optional description
    /// on to its element.
    fn optional_accessibility_description(
        mut self,
        description: impl IntoReactive<Option<SharedString>>,
    ) -> Self {
        self.node().bind_attr(description, |a, description| {
            if description.is_some() || a.rare.is_some() {
                a.rare_mut().description = description;
            }
        });
        self
    }

    /// What it is (a button, a header, ...).
    fn role(mut self, role: impl IntoReactive<AccessibilityRole>) -> Self {
        self.node().bind_attr(role, |a, role| a.role = role);
        self
    }

    /// Its state for screen readers (`disabled` follows
    /// [`Interactive::disabled`]).
    fn accessibility_state(mut self, state: impl IntoReactive<AccessibilityState>) -> Self {
        self.node().bind_attr(state, |a, state| {
            a.state = AccessibilityState {
                disabled: a.state.disabled,
                ..state
            };
        });
        self
    }

    /// Its level for screen readers (TS: `accessibilityLevel`): a
    /// heading's (1 the top; `gpui-base`'s `aria_level`), a tree item's
    /// depth (1 at the top); 0 has none.
    fn accessibility_level(mut self, level: impl IntoReactive<u32>) -> Self {
        self.node().bind_attr(level, |a, level| {
            super::host::set_in(
                &mut a.props,
                Prop::Accessibility(AccessibilityProp::Level((level > 0).then_some(level))),
            )
        });
        self
    }

    /// The list's orientation for screen readers (ARIA's
    /// `aria-orientation`, reported on the web): `"horizontal"` or
    /// `"vertical"`, for a tab list or toolbar laid out along that axis;
    /// `None` has none.
    fn accessibility_orientation(mut self, orientation: impl IntoReactive<Option<Axis>>) -> Self {
        self.node().bind_attr(orientation, |a, orientation| {
            super::host::set_in(
                &mut a.props,
                Prop::Accessibility(AccessibilityProp::Orientation(orientation)),
            )
        });
        self
    }

    /// How changes of it the screen reader announces by itself (TS:
    /// `accessibilityLiveRegion`): TalkBack on Android, VoiceOver on macOS,
    /// the web's `aria-live`, a live region on Windows; `"polite"` when the
    /// user is idle, `"assertive"` right away.
    fn accessibility_live_region(mut self, region: impl IntoReactive<LiveRegion>) -> Self {
        self.node().bind_attr(region, |a, region| {
            super::host::set_in(
                &mut a.props,
                Prop::Accessibility(AccessibilityProp::LiveRegion(region)),
            )
        });
        self
    }

    /// The element that is the active one while it keeps the keyboard
    /// focus, which screen readers read as it changes (TS:
    /// `accessibilityActiveDescendant`; ARIA's `aria-activedescendant`):
    /// a combo box field's highlighted option, the cursor row of a list
    /// that is one stop of Tab. The element may be rendered after this
    /// one (a virtualized list's row); `None`, or a ref no rendered
    /// element carries, names none.
    fn accessibility_active_descendant(
        mut self,
        target: impl IntoReactive<Option<super::ElementRef>>,
    ) -> Self {
        self.node()
            .bind_attr(target, |a, target: Option<super::ElementRef>| {
                super::host::set_in(
                    &mut a.props,
                    Prop::Accessibility(AccessibilityProp::ActiveDescendant(
                        target.and_then(|t| t.element_target()),
                    )),
                )
            });
        self
    }

    /// The element or elements whose contents it controls, in reading order
    /// (TS: `accessibilityControls`; ARIA's `aria-controls`): a combo box
    /// field's listbox, or a disclosure button's direct rows. Accepts a
    /// single [`ElementRef`], an `Option<ElementRef>`, or a list (`Vec`,
    /// array, slice), statically or reactively; `None` or an empty list
    /// names none.
    fn accessibility_controls(mut self, targets: impl IntoReactive<super::ElementTargets>) -> Self {
        self.node()
            .bind_attr(targets, |a, targets: super::ElementTargets| {
                super::host::set_in(
                    &mut a.props,
                    Prop::Accessibility(AccessibilityProp::Controls(targets.0)),
                );
            });
        self
    }

    /// The element whose text describes it, for assistive technologies
    /// (TS: `accessibilityDescribedBy`; ARIA's `aria-describedby`): a
    /// field's error or help line, which the app places apart from it.
    /// Screen readers read that text after the name, as they read
    /// [`Accessible::accessibility_description`], whose place it takes
    /// while it names a rendered element with text. `None` names none.
    fn accessibility_described_by(
        self,
        target: impl IntoReactive<Option<super::ElementRef>>,
    ) -> Self {
        let target = target.into_reactive();
        self.accessibility_described_by_target(move || {
            target.get().and_then(|t| t.element_target())
        })
    }

    /// [`Accessible::accessibility_described_by`] with the element as a
    /// component's prop holds it (a ref from JS or from Rust): what
    /// `nsh-base`'s components pass to the view screen readers reach.
    #[doc(hidden)]
    fn accessibility_described_by_target(
        mut self,
        target: impl IntoReactive<Option<super::ElementTarget>>,
    ) -> Self {
        self.node()
            .bind_attr(target, |a, target: Option<super::ElementTarget>| {
                // None leaves it unset rather than set to none: an element
                // of the app's in a slot keeps the one the app names
                // (`slots::merged`), and one named before goes back to none
                // (`Attrs::changes`).
                if target.is_none() {
                    a.props.retain(|p| {
                        !matches!(p, Prop::Accessibility(AccessibilityProp::DescribedBy(_)))
                    });
                    return;
                }
                super::host::set_in(
                    &mut a.props,
                    Prop::Accessibility(AccessibilityProp::DescribedBy(target)),
                )
            });
        self
    }

    /// Its value for screen readers, for a range (a progress bar, a
    /// slider: `min`, `max` and `now`) or as a text; `None` has none (an
    /// indeterminate progress bar keeps its range and leaves out `now`).
    fn accessibility_value(mut self, value: impl IntoReactive<Option<AccessibilityValue>>) -> Self {
        self.node().bind_attr(value, |a, value| {
            if value.is_some() || a.rare.is_some() {
                a.rare_mut().value = value;
            }
        });
        self
    }

    /// Hides it and everything inside it from assistive technologies
    /// while `hidden` holds (TS: `accessibilityElementsHidden`): what a
    /// control shows of a value that another element of it tells screen
    /// readers already (a one-time-code input's cells, whose text field
    /// says the code).
    fn accessibility_elements_hidden(mut self, hidden: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(hidden, |a, hidden| {
            super::host::set_in(
                &mut a.props,
                Prop::Accessibility(AccessibilityProp::Hidden(hidden)),
            )
        });
        self
    }

    /// The actions assistive technologies offer on it (TS:
    /// `accessibilityActions`): `increment` and `decrement` for an
    /// adjustable element, `activate`, `longpress`, or the app's own with
    /// a label; [`Interactive::on_accessibility_action`] hears them.
    /// Bound to signals, the labels follow them in place (the interface's
    /// language): the element and the screen reader's focus on it stay,
    /// and the names its handler hears do not change.
    fn accessibility_actions(
        mut self,
        actions: impl IntoReactive<Vec<crate::AccessibilityActionDef>>,
    ) -> Self {
        self.node().bind_attr(actions, |a, actions| {
            super::host::set_in(
                &mut a.props,
                Prop::Accessibility(AccessibilityProp::Actions(actions)),
            )
        });
        self
    }
}

/// What an element's tooltip can be ([`Interactive::tooltip`]): an
/// element, shown as it is (`nsh_base`'s `Tooltip` is the tooltip itself).
pub trait IntoTooltip {
    #[doc(hidden)]
    fn apply_tooltip(self, node: &mut ElNode);
}

impl IntoTooltip for AnyElement {
    fn apply_tooltip(self, node: &mut ElNode) {
        // A hint overlay inside the element, as the core makes for JS's.
        let mut hint = ElNode::new(Tag::Overlay);
        hint.key = Some("tooltip".into());
        hint.attrs.pointer_events = PointerEvents::None;
        let gap = Points(4.0);
        for prop in [
            crate::OverlayProp::Hint(Some(crate::overlay::HINT_DELAY)),
            crate::OverlayProp::Placement(crate::overlay::Placement::Top),
            crate::OverlayProp::Offset(gap),
            crate::OverlayProp::Margin(gap),
        ] {
            super::host::set(&mut hint, Prop::Overlay(prop));
        }
        hint.children.push(self.0);
        node.children.push(hint);
    }
}

impl<C: Component> IntoTooltip for ComponentElement<C> {
    fn apply_tooltip(self, node: &mut ElNode) {
        self.into_element().apply_tooltip(node);
    }
}

/// Makes `hint`, an element whose root is a hint overlay
/// ([`super::Overlay::hint`]: `nsh_base`'s `Tooltip`), the tooltip of
/// `node` as it is, with no overlay of the core's around it (its
/// [`IntoTooltip`]).
#[doc(hidden)]
pub fn __hint_tooltip(node: &mut ElNode, hint: AnyElement) {
    let mut hint = hint.0;
    hint.key = Some("tooltip".into());
    node.children.push(hint);
}

/// A component element's node, given the host attributes of its root with
/// the methods a view takes them by: the core puts them on the root's node,
/// over the root's own ([`ComponentElement::focusable`] and the like).
struct GivenHost(ElNode);

impl Element for GivenHost {
    fn node(&mut self) -> &mut ElNode {
        &mut self.0
    }
}

impl IntoElement for GivenHost {
    fn into_element(self) -> AnyElement {
        AnyElement(self.0)
    }
}

impl Accessible for GivenHost {}
impl Interactive for GivenHost {}

/// Sets host attributes on component element `node` as `set` sets them on
/// a view.
fn give_host(node: &mut ElNode, set: impl FnOnce(GivenHost) -> GivenHost) {
    let taken = std::mem::replace(node, ElNode::new(Tag::View));
    *node = set(GivenHost(taken)).0;
}

/// Gives component element `node` `tooltip` for its root (in place of one
/// given before): the element as [`Interactive::tooltip`] makes it for a
/// view, out of the component's content.
fn give_tooltip(node: &mut ElNode, tooltip: impl IntoTooltip) {
    let mut given = ElNode::new(Tag::View);
    given.kind = ElKind::Tooltip;
    tooltip.apply_tooltip(&mut given);
    node.children.retain(|c| !matches!(c.kind, ElKind::Tooltip));
    node.children.push(given);
}

/// Elements that take touches.
pub trait Interactive: Element {
    /// A hint about it, shown above it on the desktops while the pointer
    /// rests on it (after half a second), until the pointer leaves or
    /// presses it; never on touch screens, and it never takes the pointer.
    /// The element is shown as it is; `nsh_base`'s `Tooltip` is the tooltip
    /// itself, with its own placement, delay and reports.
    fn tooltip(mut self, tooltip: impl IntoTooltip) -> Self {
        tooltip.apply_tooltip(self.node());
        self
    }

    /// A local file drag entered this desktop drop destination. The URLs
    /// describe the offered files; their contents are not read. GTK waits
    /// for its file-list preload before reporting entry.
    fn on_file_drag_enter<M>(self, listener: impl IntoListener<events::FileDragEvent, M>) -> Self {
        self.on(
            EventKind::FileDragEnter,
            events::typed(listener.into_listener(), events::file_drag),
        )
    }

    /// A local file drag left this desktop drop destination.
    fn on_file_drag_leave<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::FileDragLeave,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// Local files or directories were dropped on this desktop destination.
    fn on_file_drop<M>(self, listener: impl IntoListener<events::FileDropEvent, M>) -> Self {
        self.on(
            EventKind::FileDrop,
            events::typed(listener.into_listener(), events::file_drop),
        )
    }

    /// Makes it a drag source carrying `value` to the drop destinations of
    /// the app ([`Self::on_drop`]; TSX `dragValue`), as GPUI's `on_drag`
    /// and SwiftUI's `draggable`. A pointer drags once it moved 4 points,
    /// a finger after a long press, so a press, a context menu and a
    /// scroll still work; Escape cancels the drag. Its `data-dragging:`
    /// classes apply while it is dragged. See [`crate::drag`].
    fn drag_value(mut self, value: impl IntoReactive<DragValue>) -> Self {
        super::host::bind_prop(self.node(), value, |v| Prop::DragValue(Some(v)));
        self
    }

    /// What follows the pointer while it is dragged ([`Self::drag_value`];
    /// TSX `dragPreview`): `preview`, its top left corner at the pointer,
    /// over everything and taking no touches. Without one nothing follows
    /// the pointer.
    fn drag_preview(mut self, preview: impl IntoElement) -> Self {
        let mut holder = ElNode::new(Tag::Overlay);
        holder.key = Some("dragPreview".into());
        holder.attrs.pointer_events = PointerEvents::None;
        for prop in [
            crate::OverlayProp::DragPreview(true),
            crate::OverlayProp::Placement(crate::overlay::Placement::Bottom),
            crate::OverlayProp::Align(crate::overlay::Align::Start),
            crate::OverlayProp::Offset(Points::ZERO),
            crate::OverlayProp::Margin(Points::ZERO),
        ] {
            super::host::set(&mut holder, Prop::Overlay(prop));
        }
        holder.children.push(preview.into_element().0);
        let node = self.node();
        node.children
            .retain(|c| c.key.as_deref() != Some("dragPreview"));
        node.children.push(holder);
        self
    }

    /// Whether this drop destination takes a drag's value, asked once per
    /// drag (TSX `canDrop`, GPUI's `can_drop`). Without it, it takes every
    /// value.
    fn can_drop(mut self, can_drop: impl Into<CanDrop>) -> Self {
        super::host::set(self.node(), Prop::CanDrop(Some(can_drop.into())));
        self
    }

    /// A drag it takes came over this drop destination (TSX
    /// `onDragEnter`). Its `data-drag-over:` classes apply until it leaves.
    fn on_drag_enter<M>(self, listener: impl IntoListener<DragEvent, M>) -> Self {
        self.on(
            EventKind::DragEnter,
            events::typed(listener.into_listener(), events::drag),
        )
    }

    /// A drag it takes moved over this drop destination, and as it came:
    /// where the pointer is in it ([`DragEvent::position`], of
    /// [`DragEvent::size`]), to show where a drop would go (TSX
    /// `onDragOver`).
    fn on_drag_over<M>(self, listener: impl IntoListener<DragEvent, M>) -> Self {
        self.on(
            EventKind::DragOver,
            events::typed(listener.into_listener(), events::drag),
        )
    }

    /// The drag left this drop destination without dropping on it (TSX
    /// `onDragLeave`).
    fn on_drag_leave<M>(self, listener: impl IntoListener<DragEvent, M>) -> Self {
        self.on(
            EventKind::DragLeave,
            events::typed(listener.into_listener(), events::drag),
        )
    }

    /// A drag it takes was let go over it, with where (TSX `onDrop`).
    /// Listening makes it a drop destination; when destinations are
    /// nested, the innermost under the pointer that takes the value gets
    /// the drag. See [`crate::drag`].
    fn on_drop<M>(self, listener: impl IntoListener<DragEvent, M>) -> Self {
        self.on(
            EventKind::Drop,
            events::typed(listener.into_listener(), events::drag),
        )
    }

    /// The mouse came over it or an element inside it (never on touches):
    /// where (the DOM's `mouseenter`).
    fn on_mouse_enter<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        self.on(
            EventKind::MouseEnter,
            events::typed(listener.into_listener(), events::mouse),
        )
    }

    /// The mouse left it and the elements inside it, or the window: where
    /// it was last (the DOM's `mouseleave`).
    fn on_mouse_leave<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        self.on(
            EventKind::MouseLeave,
            events::typed(listener.into_listener(), events::mouse),
        )
    }

    /// The mouse moved over it (or an element inside it), with or without
    /// a button down ([`MouseEvent::pressed_button`]), or a modifier key
    /// changed while it rests there with none down: where, in it and in its
    /// root view, at most once per frame.
    fn on_mouse_move<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        self.on(
            EventKind::MouseMove,
            events::typed(listener.into_listener(), events::mouse),
        )
    }

    /// A mouse wheel or touchpad scrolled over it (or an element inside
    /// it): by how much ([`WheelEvent::delta`], lines or points), where and
    /// with which modifier keys. The nearest element that listens hears it;
    /// when it is nearer than any scroll view under the pointer it takes
    /// the wheel and nothing scrolls natively (a canvas zooming on
    /// Control + wheel and panning otherwise); a scroll view listening, or
    /// an element around one, only observes it.
    fn on_wheel<M>(self, listener: impl IntoListener<WheelEvent, M>) -> Self {
        self.on(
            EventKind::Wheel,
            events::typed(listener.into_listener(), events::wheel),
        )
    }

    /// A touchpad pinch over it (or an element inside it), as GPUI's
    /// `on_pinch`: by how much the scale changed since the last event
    /// ([`PinchEvent::delta`]), in which phase, where and with which
    /// modifier keys (macOS, Linux, GPUI and Safari; Windows and the other
    /// browsers report a touchpad pinch as Control + wheel, which
    /// [`Self::on_wheel`] hears). The nearest element that listens hears
    /// it; when it is nearer than any view that pinches natively it takes
    /// the pinch and nothing zooms natively; a pinch stays on the element
    /// its start went to. A pinch of fingers on a touchscreen is
    /// [`Self::on_pinch_start`]'s.
    fn on_pinch<M>(self, listener: impl IntoListener<PinchEvent, M>) -> Self {
        self.on(
            EventKind::Pinch,
            events::typed(listener.into_listener(), events::touchpad_pinch),
        )
    }

    /// A mouse button was released over it (or an element inside it): which
    /// button (`button`), where, and with the modifier keys. The primary
    /// button's release also reports [`Self::on_press_up`] (the DOM's
    /// `mouseup`).
    fn on_mouse_up<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        self.on(
            EventKind::MouseUp,
            events::typed(listener.into_listener(), events::mouse),
        )
    }

    /// A non-primary mouse button was pressed and released within the press
    /// slop without an existing action (such as a context menu or back
    /// navigation) taking either transition, as the DOM's `auxclick`: which
    /// button (`button`), where, and with the modifier keys. Dispatched after
    /// [`Self::on_mouse_up`], bubbling inside out from the nearest live view
    /// shared by the press and release hit paths to enabled listening
    /// ancestors (macOS, Windows, Linux, GPUI, Web and TUI).
    fn on_aux_click<M>(self, listener: impl IntoListener<AuxClickEvent, M>) -> Self {
        self.on(
            EventKind::AuxClick,
            events::typed(listener.into_listener(), events::aux_click),
        )
    }

    /// A hardware key went down on this view or a focused descendant.
    /// The event carries the source's logical key, its physical `code` and
    /// the modifiers and repeat state; returning from a listener cannot
    /// change handling. [`KeyEvent::default_prevented`] reports the
    /// decision made from [`Self::capture_keys`]. Notifications bubble to
    /// enabled listening ancestors within the native window; named
    /// shortcuts keep their priority.
    ///
    /// A focused native input reports only the keys it does not use (a
    /// function key, or Tab on a single-line input), to itself and around
    /// it, so a capture rule around it can take them: it keeps the keys
    /// that edit it, as its input method composes from them.
    /// A component that types into a hidden input binds the keys it reacts
    /// to while that input has the focus ([`on_key_with`](crate::element::on_key_with)
    /// with `for_focus`), as `nsh-base`'s `Terminal` does, and an input's
    /// own `on_key_press` reports the keys that edited it.
    fn on_key_down<M>(self, listener: impl IntoListener<KeyEvent, M>) -> Self {
        self.on(
            EventKind::KeyDown,
            events::typed(listener.into_listener(), events::key_event),
        )
    }

    /// A hardware key came up on the focused view, with the capture
    /// decision for this transition. It bubbles as [`Self::on_key_down`]
    /// does. A real release the source reports reaches the focused view
    /// even when its press went elsewhere; a window that loses the focus
    /// invents no releases. So not every key down gets its up: when
    /// [`lifecycle`](crate::element::lifecycle) leaves
    /// [`Lifecycle::Active`](crate::platform::Lifecycle::Active), the view
    /// loses the focus, or the app opens a menu or an alert while a key is
    /// held, treat the keys held as released (a hold's timer ends there
    /// too). A focused native input reports only the keys it lets
    /// through, as with [`Self::on_key_down`].
    fn on_key_up<M>(self, listener: impl IntoListener<KeyEvent, M>) -> Self {
        self.on(
            EventKind::KeyUp,
            events::typed(listener.into_listener(), events::key_event),
        )
    }

    /// Text an input method committed into this view, or a key typed
    /// directly into it, while it holds the focus and listens with
    /// `on_text_input`. Nothing comes while it composes; the composition's
    /// start, changes and end come as `on_composition_change`.
    fn on_text_input<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.on(
            EventKind::TextInput,
            events::typed(listener.into_listener(), events::text_input),
        )
    }

    /// An input method's composition in an input or in a view that listens
    /// with `on_text_input` started, changed or ended (including a cancel).
    fn on_composition_change<M>(self, listener: impl IntoListener<events::Composition, M>) -> Self {
        self.on(
            EventKind::CompositionChange,
            events::typed(listener.into_listener(), events::composition),
        )
    }

    /// Keys consumed on this view or a focused descendant before native
    /// defaults, using mounted rules rather than a listener's answer. The
    /// keys are canonical [`crate::keymap::Keystroke`]s, matched against
    /// the transition's canonical shortcut stroke (the backend's own
    /// matcher, not [`KeyEvent`]'s `key` or `code`); eligible app
    /// shortcuts and focused native inputs keep priority. Defaults to
    /// [`KeyCapture::None`]; removing the prop restores it.
    fn capture_keys(mut self, capture: impl IntoReactive<KeyCapture>) -> Self {
        super::host::bind_prop(self.node(), capture, Prop::KeyCapture);
        self
    }
    /// The secondary button was pressed over it (a right click,
    /// Control-click on Apple platforms): where, to open a menu at
    /// (`page_x`, `page_y`). The nearest element that listens hears it;
    /// a text input or selectable text nearer shows its own menu instead.
    fn on_context_menu<M>(self, listener: impl IntoListener<ContextMenuEvent, M>) -> Self {
        self.on(
            EventKind::ContextMenu,
            events::typed(listener.into_listener(), events::context_menu),
        )
    }

    /// The selection across the texts of a selectable view
    /// ([`Self::selectable`]) changed: the selected text, as a copy gives
    /// it, empty once nothing is selected, where it starts in the view's
    /// whole text, the box around it in the view and in its root view, and
    /// the list items its ends are in, and whether a drag is still active
    /// (TSX `onSelectionChange` of a `<View selectable>`, `{ text, start,
    /// bounds, pageBounds, anchor, focus, dragging }`). Only the outermost
    /// selectable view of an area
    /// reports it; an [`Input`](super::Input)'s own selection is its
    /// `on_selection_change`.
    fn on_text_selection_change<M>(
        self,
        listener: impl IntoListener<super::TextSelectionEvent, M>,
    ) -> Self {
        self.on(
            EventKind::SelectionChange,
            events::typed(listener.into_listener(), events::selected_text),
        )
    }

    /// It took the keyboard focus: an input, or a view that takes presses
    /// reached by Tab (or `focus()`) on the platforms that move the focus
    /// between pressables.
    fn on_focus<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::Focus,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// It lost the keyboard focus.
    fn on_blur<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::Blur,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// Handles presses: `move || ..`, or `move |e: &PressEvent| ..` for
    /// where the pointer was, the modifier keys held and the click count
    /// (`e.modifiers.shift` for a Shift-click). A press from the keyboard or
    /// an assistive technology, and backends that do not report one, give
    /// [`PressEvent::default`].
    fn on_press<M>(self, listener: impl IntoListener<PressEvent, M>) -> Self {
        self.on(
            EventKind::Press,
            events::typed(listener.into_listener(), events::press),
        )
    }

    /// Handles presses held for about half a second.
    fn on_long_press<M>(self, listener: impl IntoListener<PressEvent, M>) -> Self {
        self.on(
            EventKind::LongPress,
            events::typed(listener.into_listener(), events::press),
        )
    }

    /// A finger went down on the element.
    fn on_press_down<M>(self, listener: impl IntoListener<PressEvent, M>) -> Self {
        self.on(
            EventKind::PressDown,
            events::typed(listener.into_listener(), events::press),
        )
    }

    /// The press ended, inside or outside the element.
    fn on_press_up<M>(self, listener: impl IntoListener<PressEvent, M>) -> Self {
        self.on(
            EventKind::PressUp,
            events::typed(listener.into_listener(), events::press),
        )
    }

    /// Its frame changed (relative to its parent).
    fn on_layout<M>(self, listener: impl IntoListener<Bounds<Points>, M>) -> Self {
        self.on(
            EventKind::Layout,
            events::typed(listener.into_listener(), events::layout),
        )
    }

    /// Touches on it or inside it, every phase (custom gestures): the
    /// elements around the finger hear them from it outwards. To have them
    /// alone, claim them ([`Interactive::claim_touches`]).
    fn on_touch<M>(self, listener: impl IntoListener<TouchEvent, M>) -> Self {
        self.on(
            EventKind::Touch,
            events::typed(listener.into_listener(), events::touch),
        )
    }

    /// Claims the touches of a gesture as `claim` says (TS:
    /// `onStartShouldSetResponder`, `PanResponder`): as the responder it
    /// hears them alone (`on_responder_*`), and native scroll views and
    /// pans around it stop taking them over. Several claims may be given.
    fn claim_touches(mut self, claim: super::TouchClaim) -> Self {
        if let Some(pan) = claim.pan {
            super::host::set(self.node(), Prop::PanActivation(Some(pan)));
        }
        super::responder::of(self.node()).claims.push(claim);
        self
    }

    /// When its pans activate (TS: `panActivation`), decided on the main
    /// thread as the finger moves: its native pan (`pan_values`,
    /// `on_pan_start`) starts then, and only then, so a drawer's pan that
    /// opens it to the right leaves the drags to the left to its content
    /// (`PanActivation::default().direction(PanDirection::Right)`), and
    /// one from the screen's edge takes only those
    /// (`PanActivation::default().edge(PanEdge::Left)`). A claim on the pan
    /// ([`TouchClaim::on_pan`](super::TouchClaim::on_pan)) sets it too.
    fn pan_activation(mut self, activation: PanActivation) -> Self {
        super::host::set(self.node(), Prop::PanActivation(Some(activation)));
        self
    }

    /// As the responder, refuses to hand the touches over to an element
    /// around it that claims them (TS: `onResponderTerminationRequest`
    /// returning false); a native scroll view that started dragging first
    /// still takes them.
    fn keep_touches(mut self, keep: bool) -> Self {
        super::responder::of(self.node()).keep = keep;
        self
    }

    /// It became the responder (TS: `onResponderGrant`).
    fn on_responder_grant<M>(
        mut self,
        listener: impl IntoListener<super::ResponderEvent, M>,
    ) -> Self {
        super::responder::of(self.node()).grant = Some(listener.into_listener());
        self
    }

    /// It claimed the touches, but the responder kept them (TS:
    /// `onResponderReject`).
    fn on_responder_reject<M>(
        mut self,
        listener: impl IntoListener<super::ResponderEvent, M>,
    ) -> Self {
        super::responder::of(self.node()).reject = Some(listener.into_listener());
        self
    }

    /// As the responder, a finger went down (the first one too, after the
    /// grant; TS: `onResponderStart`).
    fn on_responder_start<M>(
        mut self,
        listener: impl IntoListener<super::ResponderEvent, M>,
    ) -> Self {
        super::responder::of(self.node()).start = Some(listener.into_listener());
        self
    }

    /// As the responder, the fingers moved (TS: `onResponderMove`).
    fn on_responder_move<M>(
        mut self,
        listener: impl IntoListener<super::ResponderEvent, M>,
    ) -> Self {
        super::responder::of(self.node()).moved = Some(listener.into_listener());
        self
    }

    /// As the responder, a finger lifted (TS: `onResponderEnd`).
    fn on_responder_end<M>(
        mut self,
        listener: impl IntoListener<super::ResponderEvent, M>,
    ) -> Self {
        super::responder::of(self.node()).end = Some(listener.into_listener());
        self
    }

    /// The last finger lifted: it is no longer the responder (TS:
    /// `onResponderRelease`).
    fn on_responder_release<M>(
        mut self,
        listener: impl IntoListener<super::ResponderEvent, M>,
    ) -> Self {
        super::responder::of(self.node()).release = Some(listener.into_listener());
        self
    }

    /// Another element or a native gesture took the touches over, or the
    /// system cancelled them (TS: `onResponderTerminate`).
    fn on_responder_terminate<M>(
        mut self,
        listener: impl IntoListener<super::ResponderEvent, M>,
    ) -> Self {
        super::responder::of(self.node()).terminate = Some(listener.into_listener());
        self
    }

    /// Drags move these values natively (by the drag's translation from
    /// where they were), with no engine work per frame; bind them to its
    /// transform to follow the finger. `on_pan_end` reports where they
    /// ended, to spring them on.
    fn pan_values(
        mut self,
        x: Option<&super::AnimatedValue>,
        y: Option<&super::AnimatedValue>,
    ) -> Self {
        let x = x.and_then(|v| v.node().live());
        let y = y.and_then(|v| v.node().live());
        let prop = Prop::PanValues(x.as_ref().map(|n| n.id()), y.as_ref().map(|n| n.id()));
        super::host::set(self.node(), prop);
        if x.is_some() || y.is_some() {
            let bound = &mut self.node().attrs.rare_mut().bound;
            bound.extend(x);
            bound.extend(y);
        }
        self
    }

    /// Enables native pans without replacing their values or listeners.
    /// A disabled pan leaves presses and scrolling to the content.
    fn pan_enabled(mut self, enabled: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(self.node(), enabled, Prop::PanEnabled);
        self
    }

    /// On iOS, a vertical pan shares descendant scroll views' touches and
    /// follows only the downward distance left after scrolling to the top;
    /// `on_pan_start` waits until that distance moves its values.
    /// Other platforms keep their normal pan and scroll arbitration.
    fn pan_scroll_handoff(mut self, enabled: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(self.node(), enabled, Prop::PanScrollHandoff);
        self
    }

    /// Enables Android's drag sharing for a bottom sheet whose upper detent is at y = 0.
    #[doc(hidden)]
    fn sheet_scroll_handoff(mut self, enabled: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(self.node(), enabled, Prop::SheetScrollHandoff);
        self
    }

    /// Two-finger pinches scale `scale` natively (multiplying the value it
    /// has when the pinch starts; TS: `pinch={{ scale }}`); bind it to its
    /// transform ([`Element::bind_scale`]). `on_pinch_start` /
    /// `on_pinch_end` report the pinches.
    fn pinch_value(mut self, scale: &super::AnimatedValue) -> Self {
        if let Some(node) = scale.node().live() {
            super::host::set(self.node(), Prop::PinchValue(Some(node.id())));
            self.node().attrs.rare_mut().bound.push(node);
        }
        self
    }

    /// Two-finger rotations turn `angle` natively, in degrees (added to
    /// the value it has when the rotation starts; TS: `rotation={{ angle
    /// }}`); bind it to its transform ([`Element::bind_rotate`]).
    fn rotation_value(mut self, angle: &super::AnimatedValue) -> Self {
        if let Some(node) = angle.node().live() {
            super::host::set(self.node(), Prop::RotationValue(Some(node.id())));
            self.node().attrs.rare_mut().bound.push(node);
        }
        self
    }

    /// A drag started on it (the platform recognizes it).
    fn on_pan_start<M>(self, listener: impl IntoListener<PanEvent, M>) -> Self {
        self.on(
            EventKind::PanStart,
            events::typed(listener.into_listener(), events::pan),
        )
    }

    /// The drag ended, with its velocity.
    fn on_pan_end<M>(self, listener: impl IntoListener<PanEvent, M>) -> Self {
        self.on(
            EventKind::PanEnd,
            events::typed(listener.into_listener(), events::pan),
        )
    }

    /// A pinch started (its scale).
    fn on_pinch_start<M>(self, listener: impl IntoListener<GestureEvent, M>) -> Self {
        self.on(
            EventKind::PinchStart,
            events::typed(listener.into_listener(), events::pinch),
        )
    }

    /// The pinch ended.
    fn on_pinch_end<M>(self, listener: impl IntoListener<GestureEvent, M>) -> Self {
        self.on(
            EventKind::PinchEnd,
            events::typed(listener.into_listener(), events::pinch),
        )
    }

    /// A two-finger rotation started (its angle).
    fn on_rotation_start<M>(self, listener: impl IntoListener<GestureEvent<Radians>, M>) -> Self {
        self.on(
            EventKind::RotationStart,
            events::typed(listener.into_listener(), events::rotation),
        )
    }

    /// The rotation ended.
    fn on_rotation_end<M>(self, listener: impl IntoListener<GestureEvent<Radians>, M>) -> Self {
        self.on(
            EventKind::RotationEnd,
            events::typed(listener.into_listener(), events::rotation),
        )
    }

    /// An assistive technology performed an action (its name).
    fn on_accessibility_action<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.on(
            EventKind::AccessibilityAction,
            events::typed(listener.into_listener(), events::action),
        )
    }

    /// Handles native event `kind` with its raw payload (the element
    /// listens to it).
    fn on<M>(mut self, kind: EventKind, listener: impl IntoListener<EventPayload, M>) -> Self {
        self.node().handlers.push((kind, listener.into_listener()));
        self
    }

    /// Presses also count this far outside it.
    fn hit_slop(mut self, insets: impl IntoReactive<EdgeInsets>) -> Self {
        super::host::bind_prop(self.node(), insets, Prop::HitSlop);
        self
    }

    /// Marks the view as a `ContextMenu`'s trigger ([`Prop::ContextMenuTrigger`]):
    /// on the web it takes the context menu of a link inside it. `nsh-base`'s
    /// `ContextMenu` sets it; apps use that.
    #[doc(hidden)]
    fn __context_menu_trigger(mut self, on: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(self.node(), on, Prop::ContextMenuTrigger);
        self
    }

    /// Where the view goes as a link, carried to the platform as data
    /// ([`Prop::Href`]). `nsh-base`'s `Link` sets it from its `href`, and
    /// `TextView` on the span of each of its links; apps use those.
    #[doc(hidden)]
    fn __link_href(mut self, href: impl IntoReactive<Option<SharedString>>) -> Self {
        super::host::bind_prop(self.node(), href, |href: Option<SharedString>| {
            Prop::Href(href.map(|href| href.to_arc()))
        });
        self
    }

    /// How long a press must last to be a long press, in milliseconds.
    fn long_press_delay(mut self, ms: f32) -> Self {
        super::host::set(self.node(), Prop::LongPressDelay(Some(ms)));
        self
    }

    /// The press ripple (Android).
    fn ripple(mut self, ripple: crate::props::Ripple) -> Self {
        super::host::set(self.node(), Prop::Ripple(Some(ripple)));
        self
    }

    /// The view's corners are its parent's, inside the parent's borders:
    /// a box clipping inside a parent whose style the app sets (a
    /// component's root) clips to the parent's rounded corners.
    #[doc(hidden)]
    fn parent_corners(mut self) -> Self {
        super::host::set(self.node(), Prop::ParentCorners(true));
        self
    }

    /// The view is a box of its own even when nothing styles its layout:
    /// a component's root holding one view of its own that fills it, which
    /// would otherwise be laid out in the root's place and fill the root's
    /// parent.
    #[doc(hidden)]
    fn own_box(mut self) -> Self {
        super::host::set(self.node(), Prop::OwnBox(true));
        self
    }

    /// The elevation shadow (Android).
    fn elevation(mut self, elevation: impl Into<Points>) -> Self {
        super::host::set(self.node(), Prop::Elevation(elevation.into()));
        self
    }

    /// The system material of a backdrop blur (iOS).
    fn backdrop_material(mut self, material: crate::BackdropMaterial) -> Self {
        super::host::set(self.node(), Prop::BackdropMaterial(material));
        self
    }

    /// The scroll view it floats over and the edge of it it sits at
    /// (`ios={{ scrollEdgeElement }}`): a bottom toolbar, a floating button
    /// placed over a list. From iOS 26 the scroll edge effect of that
    /// scroll view takes its shape from what the view shows, as it does
    /// from a bar, so the content scrolled under it fades out instead of
    /// being cut by it. Elsewhere a fade the app draws under the view
    /// gives the same separation. `None` names none.
    fn scroll_edge_element(
        mut self,
        scroll_view: impl IntoReactive<Option<super::ElementRef>>,
        edge: crate::ScrollEdge,
    ) -> Self {
        let target =
            scroll_view
                .into_reactive()
                .map(move |scroll_view: Option<super::ElementRef>| {
                    let scroll_view = scroll_view?.element_target()?;
                    Some(super::ScrollEdgeTarget { scroll_view, edge })
                });
        super::host::bind_prop(self.node(), target, Prop::ScrollEdgeElement);
        self
    }

    /// The native material the view draws with on macOS
    /// (`macos={{ backdrop }}`): an `NSVisualEffectView`, or none.
    fn macos_backdrop(mut self, backdrop: impl IntoReactive<Option<crate::MacOsBackdrop>>) -> Self {
        super::host::bind_prop(self.node(), backdrop, Prop::MacOsBackdrop);
        self
    }

    /// The system's blur of what is behind a transparent window, under the
    /// view's box and corners, on Windows 11 and later
    /// (`windows={{ backdrop }}`), or none.
    fn windows_backdrop(
        mut self,
        backdrop: impl IntoReactive<Option<crate::WindowsBackdrop>>,
    ) -> Self {
        super::host::bind_prop(self.node(), backdrop, Prop::WindowsBackdrop);
        self
    }

    /// The id UI tests find it by.
    fn test_id(mut self, id: &str) -> Self {
        super::host::set(self.node(), Prop::TestId(Some(id.into())));
        self
    }

    /// The HTML element the web draws the view as (a paragraph, a
    /// landmark, a list), for search engines and readers of the page's
    /// markup, where `role` cannot say it: headings are
    /// `role(AccessibilityRole::Header)` with a level, links `Link`s. The
    /// other platforms ignore it.
    fn web_element(mut self, element: crate::WebElement) -> Self {
        super::host::set(self.node(), Prop::WebElement(Some(element)));
        self
    }

    /// Whether a desktop press drags the window and a double click follows
    /// the system's title-bar behavior. The nearest explicit value wins;
    /// inputs and press/touch handlers inside a drag region stay interactive.
    /// On the native desktop backends (AppKit, Win32 and GTK), background
    /// clicks reach the app on release, including ancestor press handlers;
    /// dragging does not deliver a click.
    /// Set false on a child to exclude it from its parent's drag region.
    fn window_drag(mut self, enabled: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(self.node(), enabled, |enabled| {
            Prop::WindowDrag(Some(enabled))
        });
        self
    }

    /// Makes the view one of the system's window buttons in a title bar the
    /// app draws (TS: `desktop={{ windowControl }}`): the platform hit-tests
    /// it as that button (the snap layouts over a maximize button on
    /// Windows) and carries out its press.
    fn window_control(mut self, control: crate::desktop::WindowControl) -> Self {
        super::host::set(self.node(), Prop::WindowControl(Some(control)));
        self
    }

    /// Pressing the view resizes a frameless window by `edge` (TS:
    /// `desktop={{ windowResize }}`).
    fn window_resize(mut self, edge: crate::desktop::ResizeEdge) -> Self {
        super::host::set(self.node(), Prop::WindowResize(Some(edge)));
        self
    }

    /// Whether the view is a stop of the keyboard focus (Tab): true makes
    /// any view one, whether or not it takes presses (a component that
    /// takes its keys while focused, through `on_focus` / `on_blur` and the
    /// keymap, without taking the presses of a pressable around it); false
    /// leaves a view that takes presses to the pointer, as a backdrop that
    /// closes a popover is. Unset, the views that take presses are stops
    /// ([`crate::ViewProps::focus_stop`]).
    fn focusable(mut self, focusable: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(self.node(), focusable, |focusable| {
            Prop::Focusable(Some(focusable))
        });
        self
    }

    /// `nativeID`: names the view for others: inputs find an input accessory
    /// by it, and the embedding app a scroll view it watches (`watchScroll`).
    fn native_id(mut self, id: &str) -> Self {
        super::host::set(self.node(), Prop::NativeId(Some(id.into())));
        self
    }

    /// Styles while pressed (native: nothing runs).
    fn active(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.style().extend_as(Variant::ACTIVE, s);
        self
    }

    /// Styles while a pointer hovers it (iPad, Mac, mice).
    fn hover(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.style().extend_as(Variant::HOVER, s);
        self
    }

    /// Styles while focused.
    fn focus(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.style().extend_as(Variant::FOCUS, s);
        self
    }

    /// Styles while focused and showing it (Tailwind's `focus-visible:`;
    /// TS: `focusVisibleStyle`): the keyboard moved the focus there, or it
    /// is an input that edits. Focus a press gave shows [`Self::focus`]'s
    /// styles only: the ring for keyboard users goes here.
    fn focus_visible(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.style().extend_as(Variant::FOCUS_VISIBLE, s);
        self
    }

    /// Styles while it or an element inside it is focused (Tailwind's
    /// `focus-within:`; TS: `focusWithinStyle`): a field's frame ringed
    /// while the input in it edits. An overlay's content is inside the
    /// element the overlay is in.
    fn focus_within(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.style().extend_as(Variant::FOCUS_WITHIN, s);
        self
    }

    /// Styles while [`Interactive::disabled`] (Tailwind's `disabled:`).
    fn disabled_style(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.style().extend_as(Variant::DISABLED, s);
        self
    }

    /// No presses nor press feedback; screen readers say it is disabled.
    fn disabled(mut self, disabled: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(disabled, |a, disabled| {
            a.disabled = disabled;
            a.state.disabled = disabled;
        });
        self
    }

    /// An app's style while selected (`accessibility_state` `selected`;
    /// TS: a `Button`'s `selectedStyle`), as `selected:` classes apply.
    fn selected_style(mut self, style: impl IntoReactive<Style>) -> Self {
        Style::apply(self.node(), style, Variant::SELECTED, |a, patch| {
            super::host::set_in(&mut a.props, Prop::SelectedStyle(patch))
        });
        self
    }

    /// An app's style while checked (`accessibility_state` `checked`, not
    /// mixed: a checkbox's, a switch's, a radio's), as `checked:` classes
    /// apply.
    fn checked_style(mut self, style: impl IntoReactive<Style>) -> Self {
        Style::apply(self.node(), style, Variant::CHECKED, |a, patch| {
            super::host::set_in(&mut a.props, Prop::CheckedStyle(patch))
        });
        self
    }

    /// An app's style while indeterminate (`accessibility_state` `checked`
    /// mixed: a checkbox's `indeterminate`), as `indeterminate:` classes
    /// apply.
    fn indeterminate_style(mut self, style: impl IntoReactive<Style>) -> Self {
        Style::apply(self.node(), style, Variant::INDETERMINATE, |a, patch| {
            super::host::set_in(&mut a.props, Prop::IndeterminateStyle(patch))
        });
        self
    }

    /// An app's style while expanded (`accessibility_state` `expanded`: a
    /// `Popover`'s or `Menu`'s trigger while its popup is open), as
    /// `aria-expanded:` classes apply.
    fn expanded_style(mut self, style: impl IntoReactive<Style>) -> Self {
        Style::apply(self.node(), style, Variant::EXPANDED, |a, patch| {
            super::host::set_in(&mut a.props, Prop::ExpandedStyle(patch))
        });
        self
    }

    /// An app's style while a toggle button is on (`accessibility_state`
    /// `pressed`, not mixed), as `aria-pressed:` classes apply. Not
    /// `.active(..)`, a press in progress.
    fn pressed_style(mut self, style: impl IntoReactive<Style>) -> Self {
        Style::apply(self.node(), style, Variant::ARIA_PRESSED, |a, patch| {
            super::host::set_in(&mut a.props, Prop::PressedStyle(patch))
        });
        self
    }

    /// Styles it as checked while `checked` holds (its `checked:` classes
    /// and [`Self::checked_style`]), as a part of a control that is: a
    /// switch's track and thumb, a checkbox's mark (`gpui-base`'s
    /// `SwitchThumb::new(checked)`). Screen readers hear it from the
    /// control alone, so the part is no second checkable element.
    fn project_checked(mut self, checked: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(checked, |a, checked| {
            project(a, crate::tailwind::state::CHECKED, checked)
        });
        self
    }

    /// Styles it as indeterminate while `indeterminate` holds (its
    /// `indeterminate:` classes and [`Self::indeterminate_style`]), as a
    /// part of a control that is: a checkbox's indicator (`gpui-base`'s
    /// `CheckboxIndicator::state(CheckboxState::Indeterminate)`). Screen
    /// readers hear it from the control alone.
    fn project_indeterminate(mut self, indeterminate: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(indeterminate, |a, indeterminate| {
            project(a, crate::tailwind::state::INDETERMINATE, indeterminate)
        });
        self
    }

    /// Styles it as disabled while `disabled` holds (its `disabled:`
    /// classes and [`Self::disabled_style`]), as a part of a disabled
    /// control (`gpui-base`'s `SwitchThumb::disabled`). The control takes
    /// no presses and tells screen readers; the part keeps its own.
    fn project_disabled(mut self, disabled: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(disabled, |a, disabled| {
            project(a, crate::tailwind::state::DISABLED, disabled)
        });
        self
    }

    /// Styles it as hovered while `hovered` holds (its `hover:` classes,
    /// and the `group-hover:` classes inside it when it is a group), as a
    /// part whose hovers a component's hit layer over it takes: a table's
    /// row while the pointer is over it anywhere. Its mouse events stay the
    /// hit layer's.
    fn project_hovered(mut self, hovered: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(hovered, |a, hovered| {
            project(a, crate::tailwind::state::HOVERED, hovered)
        });
        self
    }

    /// Styles it as focused while `focused` holds (its `focus:` classes
    /// and focus styles), as the part the keyboard is on inside a control
    /// that keeps the focus itself: the cell of a one-time-code input that
    /// takes the next character, the highlighted option of a list (NSH
    /// has no active descendant). The platform's focus stays where it is.
    /// While the focus shows (the control's `focus-visible:`) the part
    /// shows it too, so `focus-visible:` on it is the cursor the keyboard
    /// moves and stays off after a press.
    fn project_focused(mut self, focused: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(focused, |a, focused| {
            project(a, crate::tailwind::state::FOCUSED, focused)
        });
        self
    }

    /// Styles it as pressed while the group `group` around it is (its
    /// `active:` classes and [`Self::active`] styles), as a part of a
    /// control held down: a switch's thumb that stretches while the switch
    /// is held. The press is the group's as the platform reports it, the
    /// one the group's own `active:` follows: it holds while the pointer is
    /// down and ends on release or cancel. Its styles change as for any
    /// other state: `transition-*` animates what it animates (a transform,
    /// colors, opacity), and layout (a width) changes at once. Screen
    /// readers hear nothing of it; the control takes the presses.
    fn project_group_active(mut self, group: &'static str) -> Self {
        self.node().bind_attr(true, move |a, _: bool| {
            a.rare_mut().projected_active = Some(group)
        });
        self
    }

    /// Gives it the boolean `data-*` attribute `name` (without `data-`)
    /// while `on` holds, as Tailwind's `data-<name>:` variant reads it: its
    /// `data-<name>:` classes apply, and with `group` the
    /// `group-data-<name>:` classes inside it (a calendar's day at the
    /// start of a range: `project_data("range-start", ..)`). For what a
    /// component's part shows beyond the states screen readers hear; the
    /// attribute tells them nothing. A view whose classes read none of its
    /// attributes sends nothing when they change.
    fn project_data(mut self, name: &'static str, on: impl IntoReactive<bool>) -> Self {
        self.node().bind_attr(on, move |a, on| {
            if !on && a.rare.is_none() {
                return;
            }
            let data = &mut a.rare_mut().projected_data;
            let at = data.binary_search(&name);
            match (at, on) {
                (Err(i), true) => data.insert(i, name),
                (Ok(i), false) => {
                    data.remove(i);
                }
                _ => {}
            }
        });
        self
    }
}

/// Sets or clears `bit` of the states an element shows as a part.
fn project(a: &mut Attrs, bit: u16, on: bool) {
    if on {
        a.rare_mut().projected_states |= bit;
    } else if let Some(r) = &mut a.rare {
        r.projected_states &= !bit;
    }
}

macro_rules! element {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone)]
        pub struct $name(ElNode);

        impl Element for $name {
            fn node(&mut self) -> &mut ElNode {
                &mut self.0
            }
        }

        impl IntoElement for $name {
            fn into_element(self) -> AnyElement {
                AnyElement(self.0)
            }
        }

        impl Accessible for $name {}

        impl IntoTooltip for $name {
            fn apply_tooltip(self, node: &mut ElNode) {
                self.into_element().apply_tooltip(node);
            }
        }
    };
}

element! {
    /// A view (`<view>`), made by [`view`].
    View
}

element! {
    /// A text block (`<text>`), made by [`text`].
    Text
}

element! {
    /// An image (`<image>`), made by [`image`].
    Image
}

element! {
    /// A slot's node as a view places it ([`ParentElement::slot`]):
    /// style it like a view; its children are the app's.
    SlotElement
}

element! {
    /// A list as a view lays it out ([`ParentElement::list`]).
    ListElement
}

impl Interactive for View {}
impl ParentElement for View {}

impl View {
    /// A pressable wrapper for a rendered image. The core gives it the
    /// image button's role, label and focus stop only while its content
    /// has no controls of its own. Internal to TextView.
    #[doc(hidden)]
    pub fn __fallback_image_button(mut self, alt: &str) -> Self {
        self.0.attrs.rare_mut().fallback_image_button = Some(Arc::from(alt));
        self
    }

    /// Its frame follows the element carrying `target` (a tab list's
    /// indicator on the selected tab): along the main axis of its parent
    /// (vertical in a flex column, else horizontal) it spans that element's
    /// frame, inside its own margins on that axis, wherever the element is
    /// inside its parent, in a list's row too; across it, its style places
    /// it (`bottom(px(0.))` and a height for an underline, top and bottom
    /// insets for a pill), so its style makes it [`Styled::absolute`]. The
    /// core places it after each layout, with no layout of its own and no
    /// JS: following another element changes its frame alone, and a layout
    /// that moves the element moves it in the same batch. Scroll views and
    /// lists in between count where they are scrolled, and it spans only
    /// the part of the element they show: outside them, it follows their
    /// scrolling a frame or so behind; in the same scroll view's content as the
    /// element, it moves with it natively. While `target` is `None`, or no
    /// laid out element carries it (a list's row gone, or scrolled out of
    /// view), its style alone places it; hidden (`display: none`) and shown
    /// again, it is placed at once. A view that follows nothing costs no
    /// work after layout.
    pub fn follow(mut self, target: impl IntoReactive<Option<super::ElementRef>>) -> Self {
        let target = (target.into_reactive()).map(|t: Option<super::ElementRef>| {
            t.and_then(|t| t.target()).map(super::FollowTarget)
        });
        super::host::bind_prop(&mut self.0, target, Prop::Follow);
        self
    }

    /// How it moves when [`Self::follow`] names another element: natively,
    /// with `transition` as a layout animation of its own frame alone (the
    /// rest of that commit changes at once); `None` (the default) jumps.
    /// Following an element for the first time, and a layout that moves
    /// it, place it at once.
    pub fn follow_transition(
        mut self,
        transition: impl IntoReactive<Option<crate::LayoutTransition>>,
    ) -> Self {
        super::host::bind_prop(&mut self.0, transition, Prop::FollowTransition);
        self
    }

    /// It is the shared element `key` (TS: `sharedElement`): in the commit
    /// that releases a view carrying the same key, it starts at the frame
    /// that view showed at and moves to its own natively, with
    /// [`Self::shared_transition`] (a list image opening as a large one, a
    /// card moving to another column). Only views that show pair: a source
    /// scrolled out or recycled by a list does not, and with reduced
    /// motion it is placed at once. A view with no key costs nothing.
    pub fn shared_element(mut self, key: impl IntoReactive<Option<std::sync::Arc<str>>>) -> Self {
        super::host::bind_prop(&mut self.0, key, Prop::SharedElement);
        self
    }

    /// It is the shared container `key` (TS: `sharedBounds`): it pairs and
    /// moves as [`Self::shared_element`] does, for two ends whose content
    /// differs (a card opening as its detail): the new content fades in
    /// over the old one, which fades out, and the corners go from the old
    /// view's to its own, with [`Self::shared_transition`].
    pub fn shared_bounds(mut self, key: impl IntoReactive<Option<std::sync::Arc<str>>>) -> Self {
        super::host::bind_prop(&mut self.0, key, Prop::SharedBounds);
        self
    }

    /// The scope of the shared element keys on it and in it (TS:
    /// `sharedScope`): views pair, and a hero page or a zooming page finds
    /// its source, only with the same key in the same scope, the nearest
    /// one set around a view (itself included) being its scope. Two lists
    /// showing the same items keep their keys apart this way; a page set
    /// to the scope of one of them grows out of that one. Changing it moves
    /// nothing. `None` (the default): keys pair as they do without scopes.
    pub fn shared_scope(mut self, scope: impl IntoReactive<Option<std::sync::Arc<str>>>) -> Self {
        super::host::bind_prop(&mut self.0, scope, Prop::SharedScope);
        self
    }

    /// How it moves as a shared element (TS: `sharedTransition`); `None`
    /// (the default) eases in and out over 300ms.
    pub fn shared_transition(
        mut self,
        transition: impl IntoReactive<Option<crate::LayoutTransition>>,
    ) -> Self {
        super::host::bind_prop(&mut self.0, transition, Prop::SharedTransition);
        self
    }

    /// How its content follows its bounds while it moves as a shared
    /// element (TS: `sharedResize`). [`SharedResize::Layout`] (the
    /// default) lays it out at both ends and moves each view in it from one
    /// layout to the other with the bounds; [`SharedResize::Clip`] keeps
    /// the layout of where it is going and clips it to the moving bounds,
    /// [`SharedResize::Scale`] scales that layout to them, evenly, filling
    /// their width (Compose's `ScaleToBounds`). Its own background, border
    /// and corners follow the bounds either way, and once they settle the
    /// content shows as its `overflow` says.
    ///
    /// ```
    /// # use nsh_core::{SharedResize, element::view};
    /// let photo = view().shared_resize(SharedResize::Scale);
    /// ```
    ///
    /// [`SharedResize::Layout`]: crate::SharedResize::Layout
    /// [`SharedResize::Clip`]: crate::SharedResize::Clip
    /// [`SharedResize::Scale`]: crate::SharedResize::Scale
    pub fn shared_resize(mut self, resize: impl IntoReactive<crate::SharedResize>) -> Self {
        super::host::bind_prop(&mut self.0, resize, Prop::SharedResize);
        self
    }
}
impl Interactive for SlotElement {}
impl Interactive for Text {}
impl Interactive for Image {}

/// A text's children are its spans, as nested `<text>`s in JS: texts with
/// styles and presses of their own (a link inside a sentence), strings,
/// and views and images placed inline, wrapping with the words. The core
/// merges them into one paragraph.
impl ParentElement for Text {
    fn child<M>(mut self, child: impl IntoChild<M>) -> Self {
        let at = self.0.children.len();
        child.__push_into(&mut self.0.children);
        for el in &mut self.0.children[at..] {
            *el = span(std::mem::replace(el, ElNode::new(Tag::View)));
        }
        self
    }

    fn children(mut self, children: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.0
            .children
            .extend(children.into_iter().map(|c| span(c.into_element().0)));
        self
    }
}

/// A child of a text: a bare string (a text with nothing of its own) is a
/// piece of its content, anything else a span or an inline element.
fn span(mut el: ElNode) -> ElNode {
    if el.tag == Tag::Text
        && matches!(el.kind, ElKind::Plain)
        && el.key.is_none()
        && el.children.is_empty()
        && el.handlers.is_empty()
        && el.style.is_empty()
        && el.attrs == Attrs::default()
        && !el.is_bound()
    {
        el.kind = ElKind::Raw;
    }
    el
}

impl Text {
    /// The original source of this text, with local UTF-16 ranges mapped to
    /// absolute UTF-8 byte offsets. `None` clears the source mapping.
    pub fn text_source(
        mut self,
        source: impl IntoReactive<Option<Arc<crate::TextSource>>>,
    ) -> Self {
        super::host::bind_prop(&mut self.0, source, Prop::TextSource);
        self
    }

    /// Its final layout, each time it is laid out anew: the platform text
    /// engine's own hit testing, caret and range boxes
    /// ([`crate::TextGeometry`]), where `onTextLayout`'s lines only allow
    /// an estimate. Rust-only, on a Rust component's text; JS keeps
    /// `onTextLayout`.
    pub fn on_text_layout(mut self, listener: impl Fn(&crate::TextGeometry) + 'static) -> Self {
        self.0.handlers.push((
            EventKind::TextLayout,
            super::Listener::from(move |payload: &EventPayload| {
                if let EventPayload::TextLayout(_) = payload
                    && let Some(geometry) = crate::text::GeometryScope::current()
                {
                    listener(&geometry);
                }
            }),
        ));
        self
    }

    /// The highlight of its selection, when it is selectable.
    pub fn selection_color(mut self, color: impl IntoReactive<Hsla>) -> Self {
        super::host::bind_prop(&mut self.0, color, |c: Hsla| {
            Prop::SelectionColor(Some(Color::from(c)))
        });
        self
    }

    /// Shrinks the font, down to `min_scale` of it, to fit its lines.
    pub fn shrink_to_fit(mut self, min_scale: impl IntoReactive<f32>) -> Self {
        super::host::set(&mut self.0, Prop::AdjustsFontSizeToFit(true));
        super::host::bind_prop(&mut self.0, min_scale, Prop::MinimumFontScale);
        self
    }

    /// Whether its fonts follow the system's text size (true by default;
    /// TS: `allowFontScaling`).
    pub fn allow_font_scaling(mut self, allow: impl IntoReactive<bool>) -> Self {
        super::host::bind_prop(&mut self.0, allow, Prop::AllowFontScaling);
        self
    }

    /// At most this multiple of its fonts' sizes with the system's text
    /// size (TS: `maxFontSizeMultiplier`; 0: no limit).
    pub fn max_font_size_multiplier(mut self, multiplier: impl IntoReactive<f32>) -> Self {
        super::host::bind_prop(&mut self.0, multiplier, Prop::MaxFontSizeMultiplier);
        self
    }
}

impl Image {
    /// Shown until it loads (a URL, an `asset:/` URI or an
    /// [`super::ImageAsset`]).
    pub fn placeholder(mut self, src: impl IntoReactive<super::ImageSrc>) -> Self {
        super::host::bind_prop(&mut self.0, src, |src: super::ImageSrc| {
            Prop::Image(crate::ImageProp::Placeholder(Some(ImageSource {
                uri: src.uri.to_arc(),
                size: src.size.map(|(w, h)| crate::geometry::size_pt(w, h)),
                scales: src.scales,
                data: src.data,
            })))
        });
        self
    }

    /// Draws its opaque pixels in `color` (a template image, an icon).
    pub fn tint_color(self, color: impl IntoReactive<super::AdaptiveColor>) -> Self {
        Styled::tint_color(self, color)
    }

    /// Blurs it.
    pub fn blur_radius(mut self, radius: impl Into<Points>) -> Self {
        super::host::set(
            &mut self.0,
            Prop::Image(crate::ImageProp::BlurRadius(radius.into())),
        );
        self
    }

    /// Fades it in over `ms` milliseconds once loaded.
    pub fn fade_duration(mut self, ms: impl IntoReactive<f32>) -> Self {
        super::host::bind_prop(&mut self.0, ms, |ms| {
            Prop::Image(crate::ImageProp::FadeDuration(Some(ms)))
        });
        self
    }

    /// It loaded: its size in pixels.
    pub fn on_load<M>(self, listener: impl IntoListener<Size<DevicePixels>, M>) -> Self {
        self.on(
            EventKind::Load,
            events::typed(listener.into_listener(), events::pixel_size),
        )
    }

    /// It failed to load (the message).
    pub fn on_error<M>(self, listener: impl IntoListener<str, M>) -> Self {
        self.on(
            EventKind::Error,
            events::typed(listener.into_listener(), events::message),
        )
    }

    /// It started loading.
    pub fn on_load_start<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::LoadStart,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// It finished loading, or failed.
    pub fn on_load_end<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::LoadEnd,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// Its download went on: bytes so far and in all (at most every 100
    /// ms; none for images already in memory).
    pub fn on_progress<M>(self, listener: impl IntoListener<events::ImageProgress, M>) -> Self {
        self.on(
            EventKind::Progress,
            events::typed(listener.into_listener(), events::image_progress),
        )
    }
}

impl Interactive for ListElement {}
impl super::Scrollable for ListElement {}

impl ListElement {
    /// The list's laid-out content size changed (in points; TS:
    /// `onContentSizeChange`): reported at most once per commit without
    /// requiring a scroll, after visible rows finish measuring.
    pub fn on_content_size_change<M>(self, listener: impl IntoListener<Size<Points>, M>) -> Self {
        self.on(
            EventKind::ContentSizeChange,
            events::typed(listener.into_listener(), events::size),
        )
    }

    /// The viewable rows changed (TS: `onViewableItemsChange`).
    pub fn on_viewable_items_change<M>(
        self,
        listener: impl IntoListener<super::virtual_list::ViewableItems, M>,
    ) -> Self {
        self.on(
            EventKind::ViewableItemsChange,
            events::typed(listener.into_listener(), super::virtual_list::viewable),
        )
    }

    /// Scrolled close to the start, once the user or a scroll command
    /// moved the list (TS: `onLoadMoreAtStart`).
    pub fn on_load_more_at_start<M>(self, listener: impl IntoListener<(), M>) -> Self {
        self.on(
            EventKind::LoadMoreAtStart,
            events::typed(listener.into_listener(), events::unit),
        )
    }

    /// How close to the start [`Self::on_load_more_at_start`] fires, in
    /// viewports (default 1; TS: `loadMoreAtStartThreshold`).
    pub fn load_more_at_start_threshold(mut self, viewports: f32) -> Self {
        super::host::set(&mut self.0, Prop::LoadMoreAtStartThreshold(viewports));
        self
    }
}

impl super::ListLayout for ListElement {
    fn config(&mut self) -> &mut ListConfig {
        match &mut self.0.kind {
            ElKind::List(list) => &mut list.config,
            _ => unreachable!("a ListElement is a list"),
        }
    }

    fn bound_config(&mut self) -> &mut Vec<BoundListConfig> {
        &mut self.0.bound_list
    }
}

/// A named slot (an `Option<Slot>` prop): `Some` while the app passes
/// content for it. Placed with [`ParentElement::slot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    name: &'static str,
}

impl Slot {
    pub(crate) fn new(name: &'static str) -> Self {
        Self { name }
    }

    /// Its name (its prop's, in JS).
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// The slot's node, to style and place (its children are the app's).
    pub fn element(self) -> SlotElement {
        let mut node = ElNode::new(Tag::View);
        node.kind = ElKind::Slot(self.name);
        SlotElement(node)
    }
}

/// The app's virtualized rows (an `Items` prop): in JS the component takes
/// `each` and a row renderer like `List`. Placed with
/// [`ParentElement::list`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Items {
    name: &'static str,
}

impl Items {
    #[doc(hidden)]
    pub const fn __new(name: &'static str) -> Self {
        Self { name }
    }
}

/// A piece of the app's content to place: one JSX child
/// ([`ParentElement::children_each`]) or a list row's content
/// ([`ParentElement::list`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Child(ChildRef);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChildRef {
    /// A JS child, and whether it is text.
    Js(NodeId, JsText),
    Row,
}

/// Whether a JS child is text, and which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JsText {
    /// Not text: a view, an image, a component.
    No,
    /// A `Text`.
    Text,
    /// A string (`<Button>Save</Button>`).
    String,
}

impl Child {
    pub(crate) fn js(id: NodeId, text: JsText) -> Self {
        Self(ChildRef::Js(id, text))
    }

    pub(crate) fn row() -> Self {
        Self(ChildRef::Row)
    }

    /// The child is text: a string (`<Button>Save</Button>`, Rust's
    /// `.child("Save")`) or a `Text`. A component that wraps its children
    /// in a text of its own (a label taking its text styles) wraps this
    /// one, and places any other child (a view, an image, an icon) as it
    /// is: in a text, a view is an inline attachment that sits on the
    /// line, as tall as the text's line. A list row's content is never
    /// text.
    pub fn is_text(&self) -> bool {
        matches!(self.0, ChildRef::Js(_, JsText::Text | JsText::String))
    }

    /// The child is a string (`<Button>Save</Button>`), not a `Text`: a
    /// component whose children go in a view, where a string shows
    /// nothing, wraps it in a text and places a `Text` as it is, a block
    /// with its own layout. Internal: only the base components (`Button`)
    /// use it; not part of the public API.
    #[doc(hidden)]
    pub fn __is_string(&self) -> bool {
        matches!(self.0, ChildRef::Js(_, JsText::String))
    }
}

impl IntoElement for Child {
    fn into_element(self) -> AnyElement {
        let mut node = ElNode::new(Tag::View);
        node.kind = match self.0 {
            ChildRef::Js(id, _) => ElKind::JsChild(id),
            ChildRef::Row => ElKind::Children,
        };
        AnyElement(node)
    }
}

/// A view.
pub fn view() -> View {
    View(ElNode::new(Tag::View))
}

/// A text block showing `content`, then its children (spans:
/// [`ParentElement`] for [`Text`]).
pub fn text(content: impl IntoReactive<SharedString>) -> Text {
    let mut node = ElNode::new(Tag::Text);
    match content.into_reactive() {
        Reactive::Static(content) => node.text = Some(content),
        Reactive::Bound(content) => {
            node.text = Some(SharedString::default());
            node.bound_text = Some(content);
        }
    }
    Text(node)
}

/// An image loading `src`: a URL, a file path or `asset:/` URI, or an
/// [`super::ImageAsset`] (`asset!("logo@2x.png")`), which lays out at its
/// natural size before it loads.
pub fn image(src: impl IntoReactive<super::ImageSrc>) -> Image {
    let mut node = ElNode::new(Tag::Image);
    node.bind_attr(src, |a, src| a.rare_mut().src = Some(src));
    Image(node)
}

/// The JSX children of a component (a `Children` prop): placed where the
/// view puts it, among the view's own children.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Children {
    present: bool,
}

impl Children {
    pub(crate) fn new(present: bool) -> Self {
        Self { present }
    }

    /// The app passed none.
    pub fn is_empty(&self) -> bool {
        !self.present
    }
}

impl IntoElement for Children {
    fn into_element(self) -> AnyElement {
        let mut node = ElNode::new(Tag::View);
        node.kind = ElKind::Children;
        AnyElement(node)
    }
}

/// Another component in a view ([`Component::element`]). Its styles go
/// after the component's own, like an app's classes, and so do its inline
/// style, animated values and insets ([`Element`]'s), on the component's
/// root, which also takes its [`Self::test_id`] over its own; its state
/// styles ([`Self::active`], [`Self::hover`], [`Self::focus`],
/// [`Self::disabled_style`], [`Styled::selected`], [`Styled::checked`])
/// follow the states of that root, as an app's `active:` / `hover:`
/// classes on a TSX component do. It hears and is to
/// assistive technologies what the component says (its events and props):
/// it is not [`Interactive`] or [`Accessible`]. The few host attributes it
/// takes besides ([`ComponentBuilder::tooltip`],
/// [`ComponentBuilder::focusable`], the accessibility label, description,
/// value, actions, active descendant and controlled element) go on that
/// root's node as its test id does, over the root's own; given along a
/// chain of components whose views' roots are components, the outer wins
/// (accessibility actions add up: one named as the root's own replaces
/// it), and a TSX app's on the component's host are the outermost. A
/// component whose props have one
/// of these names keeps its own: the prop's setter comes before the method
/// (as TSX gives the component, not its root, a prop it declares), and
/// nothing of that name goes on the root. The element a
/// `#[component]`'s constructor makes (`button()`) wraps one
/// ([`ComponentBuilder`]).
pub struct ComponentElement<C: Component> {
    node: ElNode,
    _component: PhantomData<fn() -> C>,
}

impl<C: Component> ComponentElement<C> {
    /// The element of `C` given `props`: what a component's constructor
    /// (`button()`) and [`Component::element`] start from.
    #[doc(hidden)]
    pub fn __new(props: C::Props) -> Self {
        Self::new(props)
    }

    /// Its props, for the setters a `#[component]` makes on its element.
    #[doc(hidden)]
    pub fn __props_mut(&mut self) -> &mut C::Props {
        match &mut self.node.kind {
            ElKind::Component(c) => c
                .props
                .as_any_mut()
                .downcast_mut::<C::Props>()
                .expect("a component element holds its component's props"),
            _ => unreachable!("a component element is a component's"),
        }
    }

    pub(crate) fn new(props: C::Props) -> Self {
        let mut node = ElNode::new(Tag::View);
        node.kind = ElKind::Component(ComponentEl {
            name: super::component::name_of::<C>(),
            make: super::component::make_instance::<C>,
            spec: ComponentSpec::of::<C>,
            props: Box::new(props),
            on_event: Vec::new(),
            by_name: None,
            caller: super::Owner::current_or_detached(),
        });
        Self {
            node,
            _component: PhantomData,
        }
    }

    /// The element of `C` given `props`, made by the component its UI set
    /// registered, as a TSX app's `<RichEditor>`: this code does not name
    /// `C`'s own code, so a web runtime keeps it in the side module of the
    /// part that registers it and loads that module when the element is
    /// first mounted. Until the part is registered it shows nothing; it
    /// then becomes the component, with the props and handlers set here.
    /// Off WebAssembly, where nothing is loaded later, it is made by type,
    /// as [`Self::__new`] makes it.
    pub fn by_name(props: C::Props) -> Self {
        if cfg!(not(target_arch = "wasm32")) {
            return Self::new(props);
        }
        Self::named(props)
    }

    /// [`Self::by_name`] on every target (its tests).
    pub(crate) fn named(props: C::Props) -> Self {
        let mut node = ElNode::new(Tag::View);
        node.kind = ElKind::Component(ComponentEl {
            name: super::component::name_of::<C>(),
            make: super::component::missing_instance,
            spec: super::component::missing_spec,
            props: Box::new(props),
            on_event: Vec::new(),
            by_name: Some(super::component::component_type_id::<C>),
            caller: super::Owner::current_or_detached(),
        });
        Self {
            node,
            _component: PhantomData,
        }
    }

    /// Fills its slot `slot` (its prop's JS name: `header`) with `content`
    /// (in place of what filled it): the component's view places it as it
    /// is where it places the slot, with no node around it (a node of its
    /// own only where the view styles the slot).
    pub fn fill(mut self, slot: &'static str, content: impl IntoElement) -> Self {
        self.node
            .children
            .retain(|c| !matches!(c.kind, ElKind::Fill(s) if s == slot));
        let mut fill = ElNode::new(Tag::View);
        fill.kind = ElKind::Fill(slot);
        fill.children.push(content.into_element().0);
        self.node.children.push(fill);
        self
    }

    /// Fills its `Items` prop with rows of this view (TS: `each` and the
    /// row renderer, `keyExtractor`, `header`, ...): the rows,
    /// their keys, header, footer, empty view, separators, sticky rows,
    /// viewability, the refresh and the end reached are `list`'s, rendered
    /// and handled by this component; the layout and the styles are the
    /// placing component's ([`ParentElement::list`]), so `list`'s own are
    /// left out.
    pub fn items(mut self, list: super::List) -> Self {
        match <C::Props as super::Props>::ITEMS {
            Some(name) => self.node.children.push(list.into_items(name)),
            None => {
                log::error!(target: "js", "{} has no `Items` prop to fill", super::component::name_of::<C>())
            }
        }
        self
    }

    /// Styles while its root is pressed (Tailwind's `active:`; TS: an
    /// `active:` class or `activeStyle` given the component), applied
    /// natively. The root follows presses when it handles them (a
    /// [`Interactive::on_press`] of the component's view).
    pub fn active(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node.style.extend_as(Variant::ACTIVE, s);
        self
    }

    /// Styles while a pointer hovers its root (`hover:`).
    pub fn hover(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node.style.extend_as(Variant::HOVER, s);
        self
    }

    /// Styles while its root has focus (`focus:`).
    pub fn focus(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node.style.extend_as(Variant::FOCUS, s);
        self
    }

    /// Styles while its root has focus and shows it (`focus-visible:`):
    /// the keyboard moved the focus there.
    pub fn focus_visible(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node.style.extend_as(Variant::FOCUS_VISIBLE, s);
        self
    }

    /// Styles while its root or an element inside it has focus
    /// (`focus-within:`).
    pub fn focus_within(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node.style.extend_as(Variant::FOCUS_WITHIN, s);
        self
    }

    /// Styles while its root is disabled (`disabled:`): the component's
    /// view disables it ([`Interactive::disabled`], a `disabled` prop).
    pub fn disabled_style(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node.style.extend_as(Variant::DISABLED, s);
        self
    }

    /// The id UI tests find its root by (TS: `testID` given the component),
    /// as [`Interactive::test_id`] names a view.
    pub fn test_id(mut self, id: &str) -> Self {
        super::host::set(&mut self.node, Prop::TestId(Some(id.into())));
        self
    }

    /// Puts `handle` on this component: its updates go to it.
    pub fn component_ref(mut self, handle: &super::ComponentRef<C>) -> Self {
        self.node.attrs.set_component_ref(handle.element().target());
        self
    }

    /// Handles its events (they then do not reach the app). Given several
    /// times, every listener hears them, in order. The element a
    /// `#[component]`'s constructor makes has a listener method per event
    /// instead (`.on_press(..)`: [`ComponentBuilder`]); this stays for
    /// components implemented by hand.
    pub fn on_event<M>(mut self, listener: impl IntoListener<C::Event, M>) -> Self {
        let listener = listener.into_listener();
        if let ElKind::Component(c) = &mut self.node.kind {
            c.on_event.push(listener.wrap(|inner, event: &dyn Any| {
                if let Some(event) = event.downcast_ref::<C::Event>() {
                    inner(event);
                }
            }));
        }
        self
    }

    /// Handles the events `pick` picks, with the data it gives: the listener
    /// method of one event (`on_press`) that `#[derive(Event)]` generates
    /// calls it.
    #[doc(hidden)]
    pub fn __on_variant<T: ?Sized + 'static, M>(
        self,
        pick: fn(&C::Event) -> Option<&T>,
        listener: impl IntoListener<T, M>,
    ) -> Self {
        let listener = listener.into_listener();
        self.on_event(listener.wrap(move |inner, event: &C::Event| {
            if let Some(data) = pick(event) {
                inner(data);
            }
        }))
    }
}

/// The element of a `#[component]`, as its constructor makes it: a
/// component is made and set up in Rust as a primitive is (`view()`),
/// as JSX does in TSX. `#[component] fn Picker` makes `picker()` (the
/// function's name in snake case), which returns a `PickerElement` with
/// each prop at its default and
///
/// - a setter per prop, named as its field (`.disabled(..)`): a value, a
///   signal, a memo or a prop of the field's type, or a closure returning
///   one (bound); an `Option<T>` prop takes a `T` (`.label("Pick one")`),
///   a slot the content to fill it with (`.header(text(..))`), the
///   children are its [`ParentElement::child`]ren;
/// - a listener method per event, named as its TSX handler in snake case
///   (`onSelect` is `.on_select(..)`): a unit variant's takes
///   `move || ..`, a one-field variant's `move |value: &T| ..`, a
///   named-field variant's the event itself;
/// - styles ([`Styled`]: they go on the component's root), with this
///   trait's for the root's states, and a
///   [`ComponentRef`](super::ComponentRef).
///
/// A prop's setter comes before an element method of the same name (a
/// component's `selected` prop before [`Styled::selected`], its `size`
/// before [`Styled::size`]; call those as `Styled::selected(element, ..)`).
///
/// ```
/// use nsh_core::prelude::*;
///
/// /// The props of [`Picker`].
/// #[derive(Clone, PartialEq, Props)]
/// pub struct PickerProps {
///     /// The options.
///     pub options: Prop<Vec<SharedString>>,
///     /// No presses.
///     #[prop(default)]
///     pub disabled: Prop<bool>,
///     /// What screen readers say.
///     pub label: Prop<Option<SharedString>>,
/// }
///
/// /// What a [`Picker`] reports.
/// #[derive(Event)]
/// pub enum PickerEvent {
///     /// Pressed.
///     Press,
///     /// An option was picked: its index.
///     Select(u32),
/// }
///
/// /// Picks an option.
/// #[component]
/// pub fn Picker(props: PickerProps, cx: Scope<PickerEvent>) -> impl IntoElement {
///     view()
///         .disabled(props.disabled)
///         .on_press(move || cx.emit(PickerEvent::Select(0)))
/// }
///
/// #[component]
/// pub fn Form() -> impl IntoElement {
///     let busy = signal(false);
///     let picked = signal(None::<u32>);
///     view().child(
///         picker()
///             .options(vec![SharedString::from("Tea"), "Coffee".into()])
///             .disabled(move || busy.get())
///             .label("Drink")
///             .on_press(move || log::info!("pressed"))
///             .on_select(move |&index: &u32| picked.set(Some(index)))
///             .px_4()
///             .active(|s| s.opacity(0.6)),
///     )
/// }
/// ```
pub trait ComponentBuilder: Element {
    /// Its component.
    type Component: Component;

    /// The element it builds.
    #[doc(hidden)]
    fn __element(&mut self) -> &mut ComponentElement<Self::Component>;

    /// Styles while its root is pressed (Tailwind's `active:`; TS: an
    /// `active:` class or `activeStyle` given the component), applied
    /// natively. The root follows presses when it handles them (a
    /// [`Interactive::on_press`] of the component's view).
    fn active(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node().style.extend_as(Variant::ACTIVE, s);
        self
    }

    /// Styles while a pointer hovers its root (`hover:`).
    fn hover(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node().style.extend_as(Variant::HOVER, s);
        self
    }

    /// Styles while its root has focus (`focus:`).
    fn focus(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node().style.extend_as(Variant::FOCUS, s);
        self
    }

    /// Styles while its root has focus and shows it (`focus-visible:`):
    /// the keyboard moved the focus there.
    fn focus_visible(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node().style.extend_as(Variant::FOCUS_VISIBLE, s);
        self
    }

    /// Styles while its root or an element inside it has focus
    /// (`focus-within:`).
    fn focus_within(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node().style.extend_as(Variant::FOCUS_WITHIN, s);
        self
    }

    /// Styles while its root is disabled (`disabled:`): the component's
    /// view disables it ([`Interactive::disabled`], a `disabled` prop).
    fn disabled_style(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        let s = f(StyleRefinement::default());
        self.node().style.extend_as(Variant::DISABLED, s);
        self
    }

    /// A listener of its root's node, after the component's own: what
    /// the methods below give it.
    #[doc(hidden)]
    fn __listen(mut self, kind: EventKind, listener: Listener<EventPayload>) -> Self {
        self.node().handlers.push((kind, listener));
        self
    }

    /// The id UI tests find its root by (TS: `testID` given the
    /// component), as [`Interactive::test_id`] names a view.
    fn test_id(mut self, id: &str) -> Self {
        super::host::set(self.node(), Prop::TestId(Some(id.into())));
        self
    }

    /// A hint about its root, shown as [`Interactive::tooltip`] shows a
    /// view's (TS: `tooltip` given the component): the element is this
    /// view's, its root's node shows it, over a tooltip the components
    /// it holds give the same node.
    fn tooltip(mut self, tooltip: impl IntoTooltip) -> Self {
        give_tooltip(self.node(), tooltip);
        self
    }

    /// Whether its root is a stop of the keyboard focus (Tab), as
    /// [`Interactive::focusable`] says of a view: false leaves a root that
    /// takes presses to the pointer, over what the component says.
    fn focusable(mut self, focusable: impl IntoReactive<bool>) -> Self {
        give_host(self.node(), |n| n.focusable(focusable));
        self
    }

    /// What screen readers say of its root, as [`Accessible::label`] says
    /// of a view (TS: `accessibilityLabel` given the component), over the
    /// root's own. A component's own `accessibility_label` prop comes
    /// before it.
    fn accessibility_label(mut self, label: impl IntoReactive<SharedString>) -> Self {
        give_host(self.node(), |n| n.label(label));
        self
    }

    /// More about its root than its name, which screen readers read after
    /// it, as [`Accessible::accessibility_description`] (TS:
    /// `accessibilityDescription` given the component), over the root's
    /// own.
    fn accessibility_description(mut self, description: impl IntoReactive<SharedString>) -> Self {
        give_host(self.node(), |n| n.accessibility_description(description));
        self
    }

    /// Its root's value for screen readers, as
    /// [`Accessible::accessibility_value`], over the root's own while it
    /// is set.
    fn accessibility_value(mut self, value: impl IntoReactive<Option<AccessibilityValue>>) -> Self {
        give_host(self.node(), |n| n.accessibility_value(value));
        self
    }

    /// The actions assistive technologies offer on its root, after the
    /// root's own (one of the same name replaces it), as
    /// [`Accessible::accessibility_actions`];
    /// [`Self::on_accessibility_action`] hears them.
    fn accessibility_actions(
        mut self,
        actions: impl IntoReactive<Vec<crate::AccessibilityActionDef>>,
    ) -> Self {
        give_host(self.node(), |n| n.accessibility_actions(actions));
        self
    }

    /// An assistive technology performed an action on its root (its
    /// name), after the component's own listener, as
    /// [`Interactive::on_accessibility_action`].
    fn on_accessibility_action<M>(self, listener: impl IntoListener<str, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::action);
        self.__listen(EventKind::AccessibilityAction, listener)
    }

    /// The element that is the active one while its root keeps the
    /// keyboard focus, which screen readers read as it changes, as
    /// [`Accessible::accessibility_active_descendant`]: a field's
    /// highlighted option. `None` gives none: the root's own stays.
    fn accessibility_active_descendant(
        mut self,
        target: impl IntoReactive<Option<super::ElementRef>>,
    ) -> Self {
        give_host(self.node(), |n| n.accessibility_active_descendant(target));
        self
    }

    /// The element or elements whose contents its root controls, for
    /// assistive technologies, as [`Accessible::accessibility_controls`]:
    /// a field's listbox, or a disclosure button's direct rows. `None` or
    /// an empty list gives none: the root's own stays.
    fn accessibility_controls(mut self, targets: impl IntoReactive<super::ElementTargets>) -> Self {
        give_host(self.node(), |n| n.accessibility_controls(targets));
        self
    }

    /// Its root's frame, relative to its parent, after each layout that
    /// changes it (TS: `onLayout` given the component), as
    /// [`Interactive::on_layout`].
    fn on_layout<M>(self, listener: impl IntoListener<Bounds<Points>, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::layout);
        self.__listen(EventKind::Layout, listener)
    }

    /// The mouse came over its root or an element inside it (never on
    /// touches): where, as [`Interactive::on_mouse_enter`] (TS:
    /// `onMouseEnter` given the component).
    fn on_mouse_enter<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::mouse);
        self.__listen(EventKind::MouseEnter, listener)
    }

    /// The mouse left its root and the elements inside it, or the window:
    /// where it was last, as [`Interactive::on_mouse_leave`].
    fn on_mouse_leave<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::mouse);
        self.__listen(EventKind::MouseLeave, listener)
    }

    /// The mouse moved over its root (or an element inside it), with or
    /// without a button down, at most once per frame, as
    /// [`Interactive::on_mouse_move`].
    fn on_mouse_move<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::mouse);
        self.__listen(EventKind::MouseMove, listener)
    }

    /// A mouse button was released over its root or an element inside
    /// it: which, where, as [`Interactive::on_mouse_up`].
    fn on_mouse_up<M>(self, listener: impl IntoListener<MouseEvent, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::mouse);
        self.__listen(EventKind::MouseUp, listener)
    }

    /// A context menu was asked for over its root, as
    /// [`Interactive::on_context_menu`]: where, to open a menu at. A
    /// component that shows a menu of its own there keeps it, and this
    /// listener is not called.
    fn on_context_menu<M>(self, listener: impl IntoListener<ContextMenuEvent, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::context_menu);
        self.__listen(EventKind::ContextMenu, listener)
    }

    /// A local file drag entered its root, a desktop drop destination
    /// while this listens, as [`Interactive::on_file_drag_enter`].
    fn on_file_drag_enter<M>(self, listener: impl IntoListener<events::FileDragEvent, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::file_drag);
        self.__listen(EventKind::FileDragEnter, listener)
    }

    /// A local file drag left its root, as
    /// [`Interactive::on_file_drag_leave`].
    fn on_file_drag_leave<M>(self, listener: impl IntoListener<(), M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::unit);
        self.__listen(EventKind::FileDragLeave, listener)
    }

    /// Local files or directories were dropped on its root, as
    /// [`Interactive::on_file_drop`].
    fn on_file_drop<M>(self, listener: impl IntoListener<events::FileDropEvent, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::file_drop);
        self.__listen(EventKind::FileDrop, listener)
    }

    /// Text an input method committed into its root, or a key typed directly
    /// into it, while focused, as [`Interactive::on_text_input`].
    fn on_text_input<M>(self, listener: impl IntoListener<str, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::text_input);
        self.__listen(EventKind::TextInput, listener)
    }

    /// An input method's composition in its root started, changed or ended,
    /// as [`Interactive::on_composition_change`].
    fn on_composition_change<M>(self, listener: impl IntoListener<events::Composition, M>) -> Self {
        let listener = events::typed(listener.into_listener(), events::composition);
        self.__listen(EventKind::CompositionChange, listener)
    }

    /// Puts `handle` on this component: its updates go to it.
    fn component_ref(mut self, handle: &super::ComponentRef<Self::Component>) -> Self {
        self.__element()
            .node
            .attrs
            .set_component_ref(handle.element().target());
        self
    }
}

impl<C: Component> Element for ComponentElement<C> {
    fn node(&mut self) -> &mut ElNode {
        &mut self.node
    }
}

/// The content of a nested component: `.child(..)` / `.children(..)` are
/// its `Children`, [`ComponentElement::fill`] its slots, placed where its
/// view places the app's.
impl<C: Component> ParentElement for ComponentElement<C> {}

impl<C: Component> ComponentBuilder for ComponentElement<C> {
    type Component = C;

    fn __element(&mut self) -> &mut ComponentElement<C> {
        self
    }
}

impl<C: Component> IntoElement for ComponentElement<C> {
    fn into_element(self) -> AnyElement {
        AnyElement(self.node)
    }
}

#[cfg(test)]
mod file_listener_tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn file_drag_enter_keeps_all_original_listener_forms() {
        let calls = Rc::new(Cell::new(0));
        let a = calls.clone();
        let b = calls.clone();
        let c = calls.clone();
        let d = calls.clone();
        let unit: Listener<()> = (move |_: &()| c.set(c.get() + 1)).into_listener();
        let nodes = [
            view().on_file_drag_enter(move || a.set(a.get() + 1)),
            view().on_file_drag_enter(move |_: &()| b.set(b.get() + 1)),
            view().on_file_drag_enter(unit),
            view().on_file_drag_enter(move |e: &events::FileDragEvent| {
                assert_eq!(e.uris, ["file:///tmp/a%20b.png"]);
                assert_eq!(e.mime_types, ["image/png"]);
                d.set(d.get() + 1);
            }),
        ];
        let payload = EventPayload::FileDrop(vec!["file:///tmp/a%20b.png".into()]);
        for mut node in nodes {
            let listener = node
                .node()
                .handlers
                .iter()
                .find(|(kind, _)| *kind == EventKind::FileDragEnter)
                .unwrap();
            listener.1.call(&payload);
        }
        assert_eq!(calls.get(), 4);
    }
}

#[cfg(test)]
mod style_tests {
    use super::*;
    use crate::{PropertyValue, StyleKey, prelude::*};

    fn red() -> PropertyValue {
        PropertyValue::Color(Some(rgb(0xff0000).into()))
    }

    #[test]
    fn a_style_is_typed_only_with_typed_styles() {
        let declared = Style::default().with(StyleKey::Color, red());
        let typed = Style::from(StyleRefinement::default().text_color(rgb(0xff0000)));
        let bound = Style::from(StyleRefinement::default().text_color(move || rgb(0xff0000)));
        assert!(!Style::default().is_typed());
        assert!(!Style::from(StyleRefinement::default()).is_typed());
        assert!(!Style::from_decls([]).is_typed());
        assert!(!declared.is_typed());
        assert!(typed.is_typed());
        // Bound values alone, no static ones.
        assert!(bound.is_typed());
        // Kept by `with` and by `then` on either side.
        assert!(
            typed
                .clone()
                .with(StyleKey::Opacity, PropertyValue::Number(0.5.into()))
                .is_typed()
        );
        assert!(declared.then(&typed).is_typed());
        assert!(typed.then(&declared).is_typed());
        assert!(!declared.then(&declared).is_typed());
    }
}

#[cfg(test)]
mod list_element_tests {
    use std::cell::Cell;

    use super::*;
    use crate::{
        PayloadValue,
        element::{ListLayout, virtual_list},
        geometry::px,
    };

    #[test]
    fn list_element_builders_register_events_and_threshold() {
        let content_size = Rc::new(Cell::new(None));
        let viewable = Rc::new(Cell::new(None));
        let load_more_at_start = Rc::new(Cell::new(0_u32));
        let pressed = Rc::new(Cell::new(0_u32));

        let cs = content_size.clone();
        let vw = viewable.clone();
        let lms = load_more_at_start.clone();
        let pr = pressed.clone();

        let mut host = view().list(
            Items::__new("items"),
            move |l| {
                l.on_content_size_change(move |size: &Size<Points>| cs.set(Some(*size)))
                    .on_viewable_items_change(move |items: &virtual_list::ViewableItems| {
                        vw.set(Some(*items))
                    })
                    .on_load_more_at_start(move || lms.set(lms.get() + 1))
                    .load_more_at_start_threshold(1.5)
                    .on_press(move || pr.set(pr.get() + 1))
            },
            |c, _| c,
        );
        let list_node = host.node().children.pop().expect("list child");

        assert!(
            list_node
                .attrs
                .props
                .iter()
                .any(|p| matches!(p, Prop::LoadMoreAtStartThreshold(v) if *v == 1.5))
        );

        let fire = |kind: EventKind, payload: &EventPayload| {
            let (_, listener) = list_node
                .handlers
                .iter()
                .find(|(k, _)| *k == kind)
                .unwrap_or_else(|| panic!("missing handler for {kind:?}"));
            listener.call(payload);
        };

        fire(
            EventKind::ContentSizeChange,
            &EventPayload::Map(vec![
                ("width", PayloadValue::Number(320.0)),
                ("height", PayloadValue::Number(960.0)),
            ]),
        );
        assert_eq!(content_size.get(), Some(Size::new(px(320.0), px(960.0))));

        fire(
            EventKind::ViewableItemsChange,
            &virtual_list::viewable_payload(Some((2, 5)), Some((0, 3))),
        );
        assert_eq!(
            viewable.get(),
            Some(virtual_list::ViewableItems {
                viewable: Some((2, 5)),
                previous: Some((0, 3)),
            })
        );

        fire(EventKind::LoadMoreAtStart, &EventPayload::None);
        assert_eq!(load_more_at_start.get(), 1);

        fire(EventKind::Press, &EventPayload::None);
        assert_eq!(pressed.get(), 1);
    }

    #[test]
    fn follow_end_accepts_points_and_optional_points() {
        let config_of = |configure: fn(ListElement) -> ListElement| -> Option<f32> {
            let mut host = view().list(Items::__new("items"), configure, |c, _| c);
            let mut list_node = host.node().children.pop().expect("list child");
            list_node.list_config().expect("list config").follow_end
        };

        assert_eq!(config_of(|l| l.follow_end(px(40.0))), Some(40.0));
        assert_eq!(config_of(|l| l.follow_end(Some(px(24.0)))), Some(24.0));
        assert_eq!(config_of(|l| l.follow_end(None)), None);
        assert_eq!(config_of(|l| l.follow_end(px(-5.0))), Some(0.0));
    }

    #[test]
    fn position_is_last_handles_usize_max_without_overflow() {
        let runtime = super::super::reactive::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = super::super::reactive::create_root(|| {
            assert!(!Position::fixed(usize::MAX, 0).is_last());
            assert!(!Position::fixed(usize::MAX, usize::MAX).is_last());
            assert!(Position::fixed(2, 3).is_last());
            assert!(!Position::fixed(1, 3).is_last());
        });
        owner.dispose();
    }
}
