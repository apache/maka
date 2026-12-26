//! What a Rust component gives a slot the app fills from TSX
//! (`props.trigger.place(|t| t.on_press(..))`), and where it goes.
//!
//! JS makes a holder view per slot the app passes (`componentSlot`), whose
//! children are the app's JSX. The slot's element styles that holder: its
//! box in the component's layout. Everything else the element gives (its
//! accessibility, `disabled`, `focusable` and other host props, listeners,
//! touch responder and element ref: [`split`]) goes to the app's element
//! when the holder holds exactly one (any element but raw text or a list:
//! [`Core::slot_target_of`]), else to the holder. So the app's `active:`,
//! `focus:` and `disabled:` classes and state styles on its own element
//! follow the presses, focus and `disabled` the component gives it, and a
//! ref the component anchors a popup to measures the app's element: its own
//! box, also for what it draws ([`Core::content_anchor`]), as for a Rust
//! app's element.
//!
//! The app's element may be a component's host (a `Button` as a popover's
//! trigger): its props are then its view's root's, the side JS's are, and
//! its events go to the slot's component first, then to its own. Left on
//! the holder, the slot's presses would never come: the component's root
//! takes them, as the innermost press target.
//!
//! On the app's element the two sides combine ([`merged`]): what the
//! component sets wins and the app's props fill in the rest, field by
//! field (`accessibilityState`'s one by one); `disabled`, the state flags
//! and the projected states hold when either side sets them. Both sides'
//! listeners run, the component's first (the core's dispatch comes before
//! JS's). JS's ops on the element go through the core
//! ([`Core::js_slot_prop`]), which keeps JS's own values and sends the
//! combination; when the component stops giving the element its props (the
//! element leaves the holder, another joins it, the slot or the component
//! goes), JS's values come back. JS's values from before the element became
//! the slot's are read from its node: its accessibility, `disabled`,
//! `pointerEvents`, `focusable` and projected states (another host prop
//! the component sets too goes back to its default when the component
//! drops it, unless JS set it since).
//!
//! The bindings of the slot's element are live, as on the component's own
//! nodes ([`Core::bind_parts`]): their patches ([`super::views::Patch`])
//! reach the holder and the app's element the same way.
//!
//! A slot a Rust view fills has no holder of JS's: when the place gives it
//! more than itself, the component's view wraps the fill in a node of its
//! own (`Core::reconcile_wrapper`), which is a holder as JS's are. Its
//! target follows the fill's nodes as they are placed and released, and
//! the placing view's own props and listeners on the fill's element are
//! the side JS's are ([`Core::apply_target_attrs`],
//! [`Core::target_events`]). So a component's `on_focus` on its trigger
//! hears the focus of the element a Rust app passes as it does a TSX
//! app's.

use super::{Core, Kind, components::Instance};
use crate::{
    EventKind, EventMask, NodeId, Op, Prop, TextEngine,
    element::{Attrs, ElNode, SharedString},
    props::{AccessibilityProp, AccessibilityRole, AccessibilityState, PointerEvents},
    tailwind::state,
};

/// Where the non-style part of a slot's element is ([`split`]), and what
/// was applied there.
pub(super) struct SlotTarget {
    /// The component whose slot it is.
    host: NodeId,
    /// The node it is on: the holder's one element, else the holder.
    node: NodeId,
    /// The component's part, as applied.
    own: Attrs,
    /// The events the component listens to on it.
    events: EventMask,
    /// JS's own props on `node` (the placing view's, on a fill's element)
    /// that combine with the component's (none on the holder).
    js: Attrs,
    /// The events JS (or the placing view) listens to on `node`.
    js_events: EventMask,
}

/// `attrs` of a slot's element as (the holder's, the target's): the
/// styles and what shapes the holder's box stay on the holder.
pub(super) fn split(attrs: &Attrs) -> (Attrs, Attrs) {
    let (holder_rare, target_rare) = match &attrs.rare {
        Some(r) => (
            crate::element::builder::RareAttrs {
                animated: r.animated.clone(),
                inset_padding: r.inset_padding,
                inset_margin: r.inset_margin,
                src: r.src.clone(),
                drawing: r.drawing.clone(),
                selectable_view: r.selectable_view,
                continues_text: r.continues_text,
                selection_document: r.selection_document.clone(),
                document_line: r.document_line,
                render: r.render.clone(),
                ..Default::default()
            }
            .boxed(),
            crate::element::builder::RareAttrs {
                accessible: r.accessible,
                hint: r.hint.clone(),
                description: r.description.clone(),
                value: r.value.clone(),
                element_ref: r.element_ref.clone(),
                component_ref: r.component_ref.clone(),
                bound: r.bound.clone(),
                projected_states: r.projected_states,
                projected_data: r.projected_data.clone(),
                projected_active: r.projected_active,
                ..Default::default()
            }
            .boxed(),
        ),
        None => (None, None),
    };
    let target = Attrs {
        disabled: attrs.disabled,
        label: attrs.label.clone(),
        role: attrs.role,
        state: attrs.state,
        pointer_events: attrs.pointer_events,
        props: attrs.props.clone(),
        rare: target_rare,
        ..Attrs::default()
    };
    let holder = Attrs {
        inline: attrs.inline.clone(),
        class: attrs.class.clone(),
        rare: holder_rare,
        ..Attrs::default()
    };
    (holder, target)
}

/// The props of the app's element: the component's `own` over JS's `js`.
pub(super) fn merged(js: &Attrs, own: &Attrs) -> Attrs {
    let mut props = own.props.clone();
    props.extend(
        js.props
            .iter()
            .filter(|p| {
                !own.props
                    .iter()
                    .any(|o| crate::element::host::same_kind(o, p))
            })
            .cloned(),
    );
    let rare = if js.rare.is_none() && own.rare.is_none() {
        None
    } else {
        let empty = crate::element::builder::RareAttrs::default();
        let jr = js.rare.as_deref().unwrap_or(&empty);
        let or = own.rare.as_deref().unwrap_or(&empty);
        let mut data = or.projected_data.clone();
        data.extend(&jr.projected_data);
        data.sort_unstable();
        data.dedup();
        crate::element::builder::RareAttrs {
            accessible: or.accessible.or(jr.accessible),
            hint: or.hint.clone().or_else(|| jr.hint.clone()),
            description: or.description.clone().or_else(|| jr.description.clone()),
            value: or.value.clone().or_else(|| jr.value.clone()),
            element_ref: or.element_ref.clone(),
            component_ref: or.component_ref.clone(),
            bound: or.bound.clone(),
            projected_states: or.projected_states | jr.projected_states,
            projected_data: data,
            projected_active: or.projected_active.or(jr.projected_active),
            ..Default::default()
        }
        .boxed()
    };
    Attrs {
        disabled: own.disabled || js.disabled,
        label: own.label.clone().or_else(|| js.label.clone()),
        role: if own.role == AccessibilityRole::None {
            js.role
        } else {
            own.role
        },
        state: AccessibilityState {
            disabled: own.state.disabled || js.state.disabled,
            selected: own.state.selected || js.state.selected,
            checked: own.state.checked.or(js.state.checked),
            busy: own.state.busy || js.state.busy,
            expanded: own.state.expanded.or(js.state.expanded),
            pressed: own.state.pressed.or(js.state.pressed),
            current: own.state.current.or(js.state.current),
            has_popup: own.state.has_popup || js.state.has_popup,
            invalid: own.state.invalid || js.state.invalid,
        },
        pointer_events: if own.pointer_events == PointerEvents::default() {
            js.pointer_events
        } else {
            own.pointer_events
        },
        props,
        rare,
        ..Attrs::default()
    }
}

/// What JS's `prop` changes of its side of the combined props, if it is
/// one of them (false: it passes as it is).
fn absorb(js: &mut Attrs, prop: &Prop) -> bool {
    use AccessibilityProp as A;
    match prop {
        Prop::Native(crate::NativeProp::Disabled(d)) => js.disabled = *d,
        Prop::Accessibility(A::Accessible(v)) => {
            if v.is_some() || js.rare.is_some() {
                js.rare_mut().accessible = *v;
            }
        }
        Prop::Accessibility(A::Label(v)) => js.label = v.clone().map(SharedString::from),
        Prop::Accessibility(A::Hint(v)) => {
            if v.is_some() || js.rare.is_some() {
                js.rare_mut().hint = v.clone().map(SharedString::from);
            }
        }
        Prop::Accessibility(A::Description(v)) => {
            if v.is_some() || js.rare.is_some() {
                js.rare_mut().description = v.clone().map(SharedString::from);
            }
        }
        Prop::Accessibility(A::Role(v)) => js.role = *v,
        Prop::Accessibility(A::State(v)) => js.state = *v,
        Prop::Accessibility(A::Value(v)) => {
            if v.is_some() || js.rare.is_some() {
                js.rare_mut().value = v.clone();
            }
        }
        Prop::PointerEvents(v) => js.pointer_events = *v,
        Prop::ProjectedStates(v) => {
            if *v != 0 || js.rare.is_some() {
                js.rare_mut().projected_states = *v;
            }
        }
        Prop::ProjectedData(v) => {
            if !v.is_empty() || js.rare.is_some() {
                js.rare_mut().projected_data = v.to_vec();
            }
        }
        Prop::ProjectedActive(v) => {
            if v.is_some() || js.rare.is_some() {
                js.rare_mut().projected_active = *v;
            }
        }
        p if crate::element::host::reset(p).is_some() => {
            crate::element::host::set_in(&mut js.props, p.clone())
        }
        _ => return false,
    }
    true
}

impl<M: TextEngine> Core<M> {
    /// The node slot holder `holder`'s props go to: its one element (a
    /// component's host by the id its view makes the node under), else
    /// itself (no child, several, raw text, a slot or a render's holder; a
    /// list's cells are its rows, never a target).
    pub(super) fn slot_target_of(&self, holder: NodeId) -> NodeId {
        let Ok(k) = self.key(holder) else {
            return holder;
        };
        if self.nodes[k as usize].kind == Kind::List {
            return holder;
        }
        let [child] = self.nodes[k as usize].children[..] else {
            return holder;
        };
        let node = &self.nodes[child as usize];
        let id = node.id;
        if matches!(node.kind, Kind::RawText | Kind::List)
            || self.components.slot_hosts.contains_key(&id)
            || self.components.fill_holders.contains(&id)
            || self.is_render_holder(id)
        {
            return holder;
        }
        self.base_of(id)
    }

    /// The component whose slot's props app element `id` has (a host's
    /// by the id its view makes the node under).
    pub(super) fn adopted_host(&self, id: NodeId) -> Option<NodeId> {
        if self.components.adopted.is_empty() {
            return None;
        }
        let holder = self
            .components
            .adopted
            .get(&id)
            .or_else(|| self.components.adopted.get(&self.base_of(id)))?;
        self.components.slot_targets.get(holder).map(|t| t.host)
    }

    /// A view's own attributes `new` (its last ones `old`) on its node
    /// `id`, when it takes the props of a slot (it is the one element in
    /// the node a view wraps the fill in, or the root of a component whose
    /// host is the app's element in a slot): they are the side JS's are on
    /// an app's element, combined with the component's. `app` is a host's
    /// app style ([`Self::apply_attrs_over`]). False when it takes none
    /// (they apply as they are).
    pub(super) fn apply_target_attrs(
        &mut self,
        id: NodeId,
        new: &Attrs,
        old: &Attrs,
        app: Option<&crate::StylePatch>,
    ) -> bool {
        if self.components.adopted.is_empty() {
            return false;
        }
        let Some(target) = self
            .components
            .adopted
            .get(&id)
            .and_then(|holder| self.components.slot_targets.get_mut(holder))
        else {
            return false;
        };
        let (mut rest, mut side) = split(new);
        let (mut old_rest, old_side) = split(old);
        let before = merged(&old_side, &target.own);
        let after = merged(&side, &target.own);
        // Its own refs go with the rest: the combination carries the
        // component's.
        side.set_element_ref(None);
        side.set_component_ref(None);
        target.js = side;
        rest.set_element_ref(new.element_ref().cloned());
        rest.set_component_ref(new.component_ref().cloned());
        old_rest.set_element_ref(old.element_ref().cloned());
        old_rest.set_component_ref(old.component_ref().cloned());
        self.apply_attrs_over(id, &rest, &old_rest, app);
        self.apply_attrs(id, &after, &before);
        true
    }

    /// The view an overlay anchored to what `id` draws
    /// ([`crate::overlay::OverlayAnchor::Content`]) goes by: the slot's
    /// holder when `id` is the element taking a slot's props (JS's holder
    /// of the app's element, or the node a view wraps a Rust fill in), so
    /// the element's own box is what shows, whether a TSX or a Rust app
    /// passed it (the box around its children would leave out what
    /// stretches it or its minimum size), else `id`.
    pub(super) fn content_anchor(&self, id: NodeId) -> NodeId {
        if self.components.adopted.is_empty() {
            return id;
        }
        self.components.adopted.get(&id).copied().unwrap_or(id)
    }

    /// The events the component listens to on node `id` when it takes a
    /// slot's props, its own listening to `mask` now (none when it takes
    /// none).
    pub(super) fn target_events(&mut self, id: NodeId, mask: EventMask) -> EventMask {
        if self.components.adopted.is_empty() {
            return EventMask::default();
        }
        let Some(target) = self
            .components
            .adopted
            .get(&id)
            .and_then(|holder| self.components.slot_targets.get_mut(holder))
        else {
            return EventMask::default();
        };
        target.js_events = mask;
        target.events
    }

    /// Whether the slot whose props component host `id` takes listens to
    /// `event` there, its own view and JS listening (`others`) or not.
    pub(super) fn target_listens(&mut self, id: NodeId, event: EventKind, others: bool) -> bool {
        let Some(target) = self
            .components
            .adopted
            .get(&id)
            .and_then(|holder| self.components.slot_targets.get_mut(holder))
        else {
            return false;
        };
        target.js_events.set(event, others);
        target.events.contains(event)
    }

    /// JS's own props of app element `id` that combine with a component's,
    /// read from its node, and the events JS listens to on it.
    fn js_side(&self, id: NodeId) -> (Attrs, EventMask) {
        let Ok(key) = self.key(id) else {
            return (Attrs::default(), EventMask::default());
        };
        let node = &self.nodes[key as usize];
        let mut js = Attrs {
            disabled: node.states & state::DISABLED != 0,
            ..Attrs::default()
        };
        let active_group = node.parts.as_ref().and_then(|p| p.active_group());
        if node.projected != 0 || !node.rare().data.is_empty() || active_group.is_some() {
            let r = js.rare_mut();
            r.projected_states = node.projected;
            r.projected_data = node.rare().data.to_vec();
            r.projected_active = active_group;
        }
        if let Some(props) = &node.props {
            let a = &props.accessibility;
            // Its own, not the text of its tooltip.
            js.label = self
                .own_label(key)
                .unwrap_or_else(|| a.label.clone())
                .map(SharedString::from);
            js.role = a.role;
            js.state = a.state;
            js.pointer_events = props.pointer_events;
            let description = self
                .own_description(key)
                .unwrap_or_else(|| a.description.clone());
            if a.accessible.is_some()
                || a.hint.is_some()
                || description.is_some()
                || a.value.is_some()
            {
                let r = js.rare_mut();
                r.accessible = a.accessible;
                r.hint = a.hint.clone().map(SharedString::from);
                // Its own, not the text of an element describing it.
                r.description = description.map(SharedString::from);
                r.value = a.value.clone();
            }
            if props.focusable.is_some() {
                js.props.push(Prop::Focusable(props.focusable));
            }
        }
        (js, node.events)
    }

    /// Applies the slot element's attributes `new` (its last ones `old`)
    /// to slot holder `holder` of `host`'s view: its styles' part to the
    /// holder, the rest to the slot's target. `inst` is `host`'s instance
    /// when it is out of the instances (its view being reconciled).
    pub(super) fn apply_slot_attrs(
        &mut self,
        holder: NodeId,
        host: NodeId,
        new: &Attrs,
        old: &Attrs,
        inst: Option<&mut Instance>,
    ) {
        let (holder_new, own) = split(new);
        let (holder_old, _) = split(old);
        self.apply_attrs(holder, &holder_new, &holder_old);
        if own == Attrs::default() && !self.components.slot_targets.contains_key(&holder) {
            return;
        }
        self.ensure_slot_target(holder, host, inst);
        let Some(target) = self.components.slot_targets.get_mut(&holder) else {
            return;
        };
        let before = merged(&target.js, &target.own);
        let after = merged(&target.js, &own);
        target.own = own;
        let node = target.node;
        self.apply_attrs(node, &after, &before);
    }

    /// Gives the slot's target the handlers and touch responder of the
    /// slot element `el` (`holder`'s, of `host`'s view): the component's,
    /// replacing those it gave it last. The events the component listens
    /// to there.
    pub(super) fn apply_slot_handlers(
        &mut self,
        holder: NodeId,
        host: NodeId,
        el: &ElNode,
        inst: &mut Instance,
    ) -> EventMask {
        if el.handlers.is_empty()
            && el.responder.is_none()
            && !self.components.slot_targets.contains_key(&holder)
        {
            return EventMask::default();
        }
        self.ensure_slot_target(holder, host, Some(&mut *inst));
        let Some(target) = self.components.slot_targets.get(&holder) else {
            return EventMask::default();
        };
        let node = target.node;
        let old = target.events;
        let js = target.js_events;
        self.initialize_layout_listeners(host, node, el, old | js, inst);
        inst.handlers.remove(node);
        inst.handlers.remove(holder);
        inst.responders.remove(node);
        inst.responders.remove(holder);
        let mut mask = EventMask::default();
        for (kind, handler) in &el.handlers {
            mask.set(*kind, true);
            inst.handlers.push(node, *kind, handler.clone());
        }
        if let Some(responder) = &el.responder {
            mask.set(EventKind::Touch, true);
            inst.responders.insert(node, responder.clone());
        }
        self.components
            .slot_targets
            .get_mut(&holder)
            .unwrap()
            .events = mask;
        self.listen_changes(node, old, mask, js);
        mask
    }

    /// Sends the events that change on `node` as the component's go from
    /// `old` to `new`, JS listening to `js`.
    fn listen_changes(&mut self, node: NodeId, old: EventMask, new: EventMask, js: EventMask) {
        let mut changed = (old.bits() ^ new.bits()) & !js.bits();
        while changed != 0 {
            let kind = EventKind::ALL[changed.trailing_zeros() as usize];
            changed &= changed - 1;
            let _ = self.apply_op(Op::Listen {
                id: node,
                event: kind,
                enabled: new.contains(kind),
            });
        }
    }

    /// Makes `holder`'s target record if it has none, then follows the
    /// holder's content.
    fn ensure_slot_target(&mut self, holder: NodeId, host: NodeId, inst: Option<&mut Instance>) {
        self.components
            .slot_targets
            .entry(holder)
            .or_insert_with(|| SlotTarget {
                host,
                node: holder,
                own: Attrs::default(),
                events: EventMask::default(),
                js: Attrs::default(),
                js_events: EventMask::default(),
            });
        self.retarget_slot(holder, inst);
    }

    /// Moves what the component gives slot `holder`'s target to the node
    /// that is its target now (the holder's content changed): the node it
    /// leaves gets JS's own props and listeners back, the one it joins
    /// combines them with the component's. `inst` as in
    /// [`Self::apply_slot_attrs`].
    pub(super) fn retarget_slot(&mut self, holder: NodeId, inst: Option<&mut Instance>) {
        if let Ok(k) = self.key(holder) {
            self.flush_detached_node(k);
        }
        let Some(target) = self.components.slot_targets.get(&holder) else {
            return;
        };
        let new = self.slot_target_of(holder);
        if new == target.node {
            return;
        }
        let old = target.node;
        let host = target.host;
        self.leave_slot_target(holder);
        let (js, js_events) = if new == holder {
            (Attrs::default(), EventMask::default())
        } else {
            self.components.adopted.insert(new, holder);
            self.js_side(new)
        };
        let target = self
            .components
            .slot_targets
            .get_mut(&holder)
            .expect("a slot's target");
        target.node = new;
        target.js = js;
        target.js_events = js_events;
        // The node has JS's own props: the component's join them.
        let (applied, js, events) = (
            merged(&target.js, &target.own),
            target.js.clone(),
            target.events,
        );
        self.apply_attrs(new, &applied, &js);
        self.listen_changes(new, EventMask::default(), events, js_events);
        // Its handlers follow it.
        let handlers = match inst {
            Some(inst) => Some(inst),
            None => self.components.instances.get_mut(&host).map(|i| &mut **i),
        };
        if let Some(inst) = handlers {
            inst.handlers.rename(old, new);
            inst.responders.rename(old, new);
        } else {
            self.components.record_released_node(host, old);
        }
    }

    /// Host `host`'s view made its root a component (another one than
    /// `was`, the one it had): the node is now made under that component's
    /// id ([`Core::base_of`]). A slot whose props the host took by its old
    /// id (its view was made after the slot was placed, as a fill's is)
    /// moves to the new one, so the component's handlers there are found
    /// by it and its view's attributes combine with the slot's.
    pub(super) fn follow_base(&mut self, host: NodeId, was: Option<NodeId>) {
        if self.components.adopted.is_empty() {
            return;
        }
        let holder = [Some(host), was]
            .into_iter()
            .flatten()
            .find_map(|id| self.components.adopted.get(&id).copied());
        if let Some(holder) = holder {
            self.retarget_slot(holder, None);
        }
    }

    /// The component's part leaves `holder`'s target node: JS's own props
    /// and listeners come back to it (when it is still there). The record
    /// stays, on no node until it is given one.
    fn leave_slot_target(&mut self, holder: NodeId) {
        let Some(target) = self.components.slot_targets.get(&holder) else {
            return;
        };
        let (node, js, js_events, events) = (
            target.node,
            target.js.clone(),
            target.js_events,
            target.events,
        );
        let applied = merged(&target.js, &target.own);
        if node != holder {
            self.components.adopted.remove(&node);
        }
        if self.key(node).is_ok() {
            self.apply_attrs(node, &js, &applied);
            self.listen_changes(node, events, EventMask::default(), js_events);
        }
    }

    /// Slot holder `holder` stops being placed (its element went, the
    /// holder left its component, or the component went): its target gets
    /// JS's own props and listeners back and the component's handlers on
    /// it go.
    pub(super) fn drop_slot_target(&mut self, holder: NodeId) {
        if !self.components.slot_targets.contains_key(&holder) {
            return;
        }
        self.leave_slot_target(holder);
        if let Some(target) = self.components.slot_targets.remove(&holder) {
            if let Some(inst) = self.components.instances.get_mut(&target.host) {
                inst.handlers.remove(target.node);
                inst.responders.remove(target.node);
            } else {
                self.components
                    .record_released_node(target.host, target.node);
            }
        }
    }

    /// An op from JS on app element `id`, the target of a slot's props:
    /// JS's side of the props they share is kept and their combination
    /// sent; its listeners join the component's. `Some` passes as it is.
    pub(super) fn js_slot_op(&mut self, op: Op) -> Option<Op> {
        match op {
            Op::SetProp { id, prop } => {
                let holder = *self.components.adopted.get(&id)?;
                let target = self.components.slot_targets.get_mut(&holder)?;
                // `importantForAccessibility` sets whether it is an element
                // (combined) and whether its subtree is hidden (JS's).
                let (prop, hidden) = match prop {
                    Prop::Accessibility(AccessibilityProp::Important(accessible, hidden)) => (
                        Prop::Accessibility(AccessibilityProp::Accessible(accessible)),
                        Some(hidden),
                    ),
                    prop => (prop, None),
                };
                let before = merged(&target.js, &target.own);
                if !absorb(&mut target.js, &prop) {
                    return Some(Op::SetProp { id, prop });
                }
                let after = merged(&target.js, &target.own);
                if let Some(hidden) = hidden {
                    let _ = self.apply_op(Op::SetProp {
                        id,
                        prop: Prop::Accessibility(AccessibilityProp::Hidden(hidden)),
                    });
                }
                self.apply_attrs(id, &after, &before);
                None
            }
            Op::Listen { id, event, enabled } => {
                let holder = *self.components.adopted.get(&id)?;
                let target = self.components.slot_targets.get_mut(&holder)?;
                target.js_events.set(event, enabled);
                let own = target.events.contains(event);
                Some(Op::Listen {
                    id,
                    event,
                    enabled: enabled || own,
                })
            }
            Op::Release { id } => {
                self.target_released(id);
                Some(Op::Release { id })
            }
            op => Some(op),
        }
    }

    /// App element `id` goes (a component's host as its component does):
    /// the holder takes the component's part (it has no element now).
    pub(super) fn target_released(&mut self, id: NodeId) {
        if let Some(holder) = self.components.adopted.remove(&id)
            && let Some(target) = self.components.slot_targets.get_mut(&holder)
        {
            target.node = holder;
            target.js = Attrs::default();
            target.js_events = EventMask::default();
            let (applied, events, host) = (target.own.clone(), target.events, target.host);
            self.apply_attrs(holder, &applied, &Attrs::default());
            self.listen_changes(holder, EventMask::default(), events, EventMask::default());
            if let Some(inst) = self.components.instances.get_mut(&host) {
                inst.handlers.rename(id, holder);
                inst.responders.rename(id, holder);
            } else {
                self.components.record_released_node(host, id);
            }
        }
    }
}
