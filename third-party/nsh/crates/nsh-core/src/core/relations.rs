//! Elements that name other elements for assistive technologies
//! (`accessibilityActiveDescendant`, `accessibilityControls`,
//! `accessibilityDescribedBy`): a combo box's field names its highlighted
//! option and its listbox, a list that keeps the keyboard focus names its
//! cursor row, a field names its error line.
//!
//! The app names an element (a JS ref, or a Rust `ElementRef`), and the
//! platforms get the native view's id in the view's accessibility
//! ([`crate::Accessibility::active_descendant`],
//! [`crate::Accessibility::controls`],
//! [`crate::Accessibility::described_by`]). What is named is looked up
//! again before each round's views go out, so it may be rendered after the
//! view naming it (a virtualized list's row, made as the list lays out), go
//! away (scrolled out of a list: the relation names nothing then) or be
//! carried by another element (a ref moved to the row the cursor reached),
//! and the view's props go out again only when what the platform reads
//! changed.
//!
//! The element describing a view gives it its text as well, in
//! [`crate::Accessibility::description`], so every platform reads it after
//! the name, whether its accessibility has such a relation or not: the
//! labels and texts inside the element, in order, the hidden ones left
//! out. The view's own `accessibilityDescription` is kept apart while it
//! is described, and is its description again once the element named is
//! gone or has no text (ARIA's `aria-describedby` wins over
//! `aria-description` alike).
//!
//! An element with a `tooltip` takes the tooltip's text as its name
//! ([`crate::Accessibility::label`]) while it has no name of its own: no
//! `accessibilityLabel` and no labels or texts inside it (an icon-only
//! button), and the tooltip is plain text (texts in views, nothing else),
//! as the web's `title` names an element that has no other name, and GPUI
//! Kit's icon buttons do. The view's own `accessibilityLabel` is kept apart
//! and wins whenever it is set. A tooltip with images, fields or other
//! views in it says more than a name, and names nothing.
//!
//! A view floating over a scroll view names it the same way
//! (`ios={{ scrollEdgeElement }}`): the platform gets the scroll view's id
//! in [`crate::ViewProps::scroll_edge_element`], only while it is a
//! rendered scroll view.
//!
//! A custom image's pressable wrapper yields its accessibility and keyboard
//! focus to controls in the rendered content. JS can supply that content
//! after the first commit, or the renderer can change it later.
//!
//! The pass returns at once on an empty `relators`.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{Core, Key, Kind, dirty};
use crate::{
    AccessibilityRole, EventKind, NodeId, ScrollEdgeElement,
    element::{ElementTarget, ScrollEdgeTarget},
    text::TextEngine,
};

/// Active relators with an O(1) `Key -> slot` index so `sync_relations`,
/// updates, and node releases stay linear in the entries touched.
#[derive(Debug, Default)]
pub(super) struct Relators {
    items: Vec<Relator>,
    index: FxHashMap<Key, usize>,
}

impl Relators {
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn get(&self, key: Key) -> Option<&Relator> {
        self.index.get(&key).map(|&i| &self.items[i])
    }

    fn get_mut(&mut self, key: Key) -> Option<&mut Relator> {
        self.index.get(&key).map(|&i| &mut self.items[i])
    }

    fn get_or_insert(&mut self, key: Key) -> &mut Relator {
        if let Some(&i) = self.index.get(&key) {
            return &mut self.items[i];
        }
        let i = self.items.len();
        self.items.push(Relator {
            key,
            active_descendant: None,
            controls: Vec::new(),
            described_by: None,
            own_description: None,
            tooltip: false,
            own_label: None,
            fallback_image_button: None,
            scroll_edge: None,
        });
        self.index.insert(key, i);
        &mut self.items[i]
    }

    fn remove(&mut self, key: Key) -> bool {
        let Some(i) = self.index.remove(&key) else {
            return false;
        };
        self.items.swap_remove(i);
        if let Some(moved) = self.items.get(i) {
            self.index.insert(moved.key, i);
        }
        true
    }
}

/// What one view names.
#[derive(Debug)]
struct Relator {
    key: Key,
    /// Its `accessibilityActiveDescendant`.
    active_descendant: Option<ElementTarget>,
    /// Its `accessibilityControls`, in declaration order.
    controls: Vec<ElementTarget>,
    /// Its `accessibilityDescribedBy`.
    described_by: Option<ElementTarget>,
    /// Its own `accessibilityDescription`, while `described_by` is set.
    own_description: Option<Arc<str>>,
    /// It has a `tooltip`, which may name it.
    tooltip: bool,
    /// Its own `accessibilityLabel`, while `tooltip` is set.
    own_label: Option<Arc<str>>,
    /// The alt text of an image whose renderer can supply its own controls.
    fallback_image_button: Option<Arc<str>>,
    /// Its `ios={{ scrollEdgeElement }}`.
    scroll_edge: Option<ScrollEdgeTarget>,
}

impl Relator {
    fn is_empty(&self) -> bool {
        self.active_descendant.is_none()
            && self.controls.is_empty()
            && self.described_by.is_none()
            && !self.tooltip
            && self.fallback_image_button.is_none()
            && self.scroll_edge.is_none()
    }
}

/// Which single-target relation a prop sets.
#[derive(Debug, Clone, Copy)]
pub(super) enum Relation {
    ActiveDescendant,
    DescribedBy,
}

/// What a view's scalar relations give its accessibility now.
#[derive(Debug, Default, PartialEq)]
struct Resolved {
    active_descendant: Option<NodeId>,
    described_by: Option<NodeId>,
    /// Its description, while it names an element describing it.
    description: Option<Option<Arc<str>>>,
    /// Its name, while it has a `tooltip`.
    label: Option<Option<Arc<str>>>,
    scroll_edge: Option<ScrollEdgeElement>,
}

impl<M: TextEngine> Core<M> {
    /// The relations of view `key`, made when `make` (else `None` while it
    /// has none).
    fn relator(&mut self, key: Key, make: bool) -> Option<&mut Relator> {
        if make {
            Some(self.relators.get_or_insert(key))
        } else {
            self.relators.get_mut(key)
        }
    }

    /// Drops view `key` from the pass once it names nothing: its props
    /// lose the ids now, as it leaves the pass.
    fn drop_cleared(&mut self, key: Key) {
        if self.relators.get(key).is_some_and(Relator::is_empty) {
            self.relators.remove(key);
            self.apply_relations(key, Resolved::default(), &[]);
        }
    }

    pub(super) fn set_fallback_image_button(&mut self, key: Key, alt: Option<Arc<str>>) {
        if let Some(r) = self.relator(key, alt.is_some()) {
            r.fallback_image_button = alt;
            if r.fallback_image_button.is_none() {
                // Clear the derived props before the new element's own
                // props apply (the image may now be in a link).
                self.apply_image_button(key, None);
                self.drop_cleared(key);
            }
        }
    }

    fn has_accessible_control(&self, key: Key) -> bool {
        self.nodes[key as usize].children.iter().any(|&child| {
            let node = &self.nodes[child as usize];
            let props = node.props.as_deref();
            if node.is_overlay()
                || node.spare
                || node.left_behind
                || node.layout.is_some_and(|l| self.layout.displays_none(l))
                || props.is_some_and(|p| p.accessibility.hidden)
            {
                return false;
            }
            // accessible=false skips the view, not its children.
            let control = node.kind == Kind::Input
                || node.events.contains(EventKind::Press)
                || node.events.contains(EventKind::LongPress)
                || props.is_some_and(|p| {
                    p.focusable == Some(true)
                        || p.accessibility.role.is_control()
                        || matches!(
                            p.accessibility.role,
                            AccessibilityRole::Search | AccessibilityRole::Textbox
                        )
                        || !p.accessibility.actions.is_empty()
                });
            (control && props.and_then(|p| p.accessibility.accessible) != Some(false))
                || self.has_accessible_control(child)
        })
    }

    fn apply_image_button(&mut self, key: Key, alt: Option<Arc<str>>) {
        // Clearing the explicit role matters too: AppKit and ARIA still
        // expose an explicit button even when accessible is false.
        let (role, label, enabled) = match alt {
            Some(_) if self.has_accessible_control(key) => {
                (AccessibilityRole::None, None, Some(false))
            }
            Some(alt) => (AccessibilityRole::ImageButton, Some(alt), None),
            None => (AccessibilityRole::None, None, None),
        };
        let props = self.nodes[key as usize].props.get_or_insert_default();
        let a = &mut props.accessibility;
        if a.role != role
            || a.label != label
            || a.accessible != enabled
            || props.focusable != enabled
        {
            a.role = role;
            a.label = label;
            a.accessible = enabled;
            props.focusable = enabled;
            self.mark(key, dirty::VIEW_PROPS);
            self.sync_grid_role(key);
        }
    }

    /// View `key` floats over the scroll view `target` names (or over
    /// none).
    pub(super) fn set_scroll_edge(&mut self, key: Key, target: Option<ScrollEdgeTarget>) {
        let make = target.is_some();
        let Some(relator) = self.relator(key, make) else {
            return;
        };
        relator.scroll_edge = target;
        self.drop_cleared(key);
    }

    /// View `key` names the ordered views `targets` as `accessibilityControls`.
    pub(super) fn set_controls(&mut self, key: Key, targets: Vec<ElementTarget>) {
        if let Some(relator) = self.relator(key, !targets.is_empty()) {
            relator.controls = targets;
            self.drop_cleared(key);
        }
    }

    /// View `key` names `target` (or nothing) by `relation`.
    pub(super) fn set_relation(
        &mut self,
        key: Key,
        relation: Relation,
        target: Option<ElementTarget>,
    ) {
        let own = self.nodes[key as usize]
            .props
            .as_ref()
            .and_then(|p| p.accessibility.description.clone());
        let Some(relator) = self.relator(key, target.is_some()) else {
            return;
        };
        let mut restore = None;
        match relation {
            Relation::ActiveDescendant => relator.active_descendant = target,
            Relation::DescribedBy => {
                match (relator.described_by.is_some(), target.is_some()) {
                    // Its description is its own until now.
                    (false, true) => relator.own_description = own,
                    (true, false) => restore = Some(relator.own_description.take()),
                    _ => {}
                }
                relator.described_by = target;
            }
        }
        if let Some(description) = restore {
            let props = self.nodes[key as usize].props.get_or_insert_default();
            if props.accessibility.description != description {
                props.accessibility.description = description;
                self.mark(key, dirty::VIEW_PROPS);
            }
        }
        self.drop_cleared(key);
    }

    /// View `key` has a `tooltip` (`has`) or none: the tooltip's text
    /// may name it.
    pub(super) fn set_tooltip_name(&mut self, key: Key, has: bool) {
        let own = self.nodes[key as usize]
            .props
            .as_ref()
            .and_then(|p| p.accessibility.label.clone());
        let Some(relator) = self.relator(key, has) else {
            return;
        };
        let restore = match (relator.tooltip, has) {
            // Its name is its own until now.
            (false, true) => {
                relator.own_label = own;
                None
            }
            (true, false) => Some(relator.own_label.take()),
            _ => None,
        };
        relator.tooltip = has;
        if let Some(label) = restore {
            let props = self.nodes[key as usize].props.get_or_insert_default();
            if props.accessibility.label != label {
                props.accessibility.label = label;
                self.mark(key, dirty::VIEW_PROPS);
                self.sync_grid_role(key);
            }
        }
        self.drop_cleared(key);
    }

    /// Hint overlay `key` joined the view (`in_view`) or left it: the
    /// element it is a child of (Rust's `.tooltip(..)`, which puts the
    /// hint inside the element rather than setting its `tooltip`) has a
    /// tooltip, which may name it, while it is there.
    pub(super) fn set_hint_name(&mut self, key: Key, in_view: bool) {
        let parent = self.nodes[key as usize].parent;
        if parent == super::NO_KEY
            || !self.nodes[key as usize].is_overlay()
            || self.is_cut_text_overlay(self.nodes[key as usize].id)
            // An anchored hint is another element's.
            || !self
                .overlay(key)
                .is_some_and(|s| matches!(s.config.anchor, crate::overlay::OverlayAnchor::None))
            // A `tooltip` prop names its element itself.
            || self
                .overlay_state
                .tooltips
                .contains_key(&self.nodes[parent as usize].id)
        {
            return;
        }
        self.set_tooltip_name(parent, in_view);
    }

    /// View `key`'s own `accessibilityLabel`: kept apart while it has a
    /// `tooltip` (false: it has none, the label is set as it is).
    pub(super) fn set_own_label(&mut self, key: Key, label: &Option<Arc<str>>) -> bool {
        let Some(r) = self.relators.get_mut(key).filter(|r| r.tooltip) else {
            return false;
        };
        r.own_label = label.clone();
        true
    }

    /// View `key`'s own `accessibilityLabel`, when it has a `tooltip`
    /// (`None`: it has none, its label is its own).
    pub(super) fn own_label(&self, key: Key) -> Option<Option<Arc<str>>> {
        self.relators
            .get(key)
            .filter(|r| r.tooltip)
            .map(|r| r.own_label.clone())
    }

    /// View `key`'s own `accessibilityDescription`: kept apart while it
    /// is described (false: it is not, the description is set as it is).
    pub(super) fn set_own_description(&mut self, key: Key, description: &Option<Arc<str>>) -> bool {
        let Some(r) = self
            .relators
            .get_mut(key)
            .filter(|r| r.described_by.is_some())
        else {
            return false;
        };
        r.own_description = description.clone();
        true
    }

    /// View `key`'s own `accessibilityDescription`, when it is described
    /// (`None`: it is not, its description is its own).
    pub(super) fn own_description(&self, key: Key) -> Option<Option<Arc<str>>> {
        self.relators
            .get(key)
            .filter(|r| r.described_by.is_some())
            .map(|r| r.own_description.clone())
    }

    /// Whether `key` hangs from the root without passing through a parked
    /// (`spare` or `left_behind`) virtualized list cell, an uncreated
    /// scroll-culled layout ancestor, an unmounted overlay / `position: fixed`
    /// host, or a `display: none`-held modal root.
    fn in_live_tree(&self, mut key: Key) -> bool {
        while key != super::NO_KEY {
            let node = &self.nodes[key as usize];
            if node.spare
                || node.left_behind
                || (node.layout.is_some() && !node.created)
                || (node.is_overlay() && self.overlay(key).is_none_or(|s| s.host.is_none()))
                || node.root.as_ref().is_some_and(|r| r.held)
            {
                return false;
            }
            if key == self.root {
                return true;
            }
            key = node.parent;
        }
        false
    }

    /// The native views the relations of every view name now, and the
    /// text describing it, into their props: before the round's views go
    /// out.
    pub(super) fn sync_relations(&mut self) {
        let mut targets = Vec::new();
        for i in 0..self.relators.items.len() {
            let r = &self.relators.items[i];
            let key = r.key;
            targets.clear();
            for target in &r.controls {
                if let Some(id) = target.node()
                    && let Ok(k) = self.key(id)
                    && self.nodes[k as usize].created
                    && self.in_live_tree(k)
                {
                    let node_id = self.nodes[k as usize].id;
                    if !targets.contains(&node_id) {
                        targets.push(node_id);
                    }
                }
            }
            let resolved = self.resolved_relator(r);
            if r.fallback_image_button.is_some() {
                self.apply_image_button(key, r.fallback_image_button.clone());
            }
            self.apply_relations(key, resolved, &targets);
        }
    }

    /// What the relations of relator `r` give its view now.
    fn resolved_relator(&self, r: &Relator) -> Resolved {
        let named_target = |t: &ElementTarget| {
            self.key(t.node()?)
                .ok()
                .map(|k| (k, self.nodes[k as usize].id))
        };
        let named = |t: &Option<ElementTarget>| t.as_ref().and_then(named_target);
        // Only while it is on screen: a region keeps an element it took
        // out until it lets it go, and its text is no longer there.
        let describing = named(&r.described_by).filter(|&(k, _)| self.in_tree(k));
        // Once its scroll view has a native scroll view of its own: a
        // culled one is made later, in the batch's next round, which sends
        // it then; a list in its parent's viewport scrolls with that view.
        let scroll_edge = r.scroll_edge.as_ref().and_then(|t| {
            let (k, scroll_view) = named_target(&t.scroll_view)?;
            let node = &self.nodes[k as usize];
            let scrolls = matches!(node.kind, Kind::Scroll | Kind::List)
                && node.list.as_ref().is_none_or(|l| !l.parent);
            (node.created && scrolls && self.in_tree(k)).then_some(ScrollEdgeElement {
                scroll_view,
                edge: t.edge,
            })
        });
        Resolved {
            active_descendant: named(&r.active_descendant).map(|(_, id)| id),
            described_by: describing.map(|(_, id)| id),
            description: r.described_by.as_ref().map(|_| {
                describing
                    .and_then(|(k, _)| self.describing_text(k))
                    .or_else(|| r.own_description.clone())
            }),
            label: r
                .tooltip
                .then(|| r.own_label.clone().or_else(|| self.tooltip_name(r.key))),
            scroll_edge,
        }
    }

    /// The text of view `key` for a view it describes: its label, else the
    /// labels and texts inside it in order, the hidden ones left out, one
    /// space between them; `None` when it has none. A view named while
    /// hidden still describes, its hidden parts included, as the web's
    /// `aria-describedby` reads a hidden element it names: an error line is
    /// often hidden so that it is read once, with its field.
    fn describing_text(&self, key: Key) -> Option<Arc<str>> {
        let hidden = self.nodes[key as usize]
            .props
            .as_ref()
            .is_some_and(|p| p.accessibility.hidden);
        let mut out = String::new();
        self.push_describing_text(key, false, hidden, &mut out);
        let text = out.trim_end();
        (!text.is_empty()).then(|| Arc::from(text))
    }

    /// The name the `tooltip` of view `key` gives it: the tooltip's text,
    /// when the view has no text inside it (its labels and texts, the
    /// hidden ones left out; its tooltip is an overlay, left out too) and
    /// the tooltip is plain text: texts, in views or not, and nothing else.
    fn tooltip_name(&self, key: Key) -> Option<Arc<str>> {
        let mut out = String::new();
        if let Some(run) = self.folded_text(key) {
            out.push_str(run);
        }
        for &child in &self.nodes[key as usize].children {
            self.push_describing_text(child, false, false, &mut out);
        }
        if !out.trim().is_empty() {
            return None;
        }
        let content = self.tooltip_content(self.nodes[key as usize].id)?;
        if !self.plain_text(content) {
            return None;
        }
        // The tooltip of `nsh-base` is the hint overlay itself, which the
        // text walk leaves out: its children are what it says.
        let content_node = &self.nodes[content as usize];
        if content_node.is_overlay() {
            for &child in &content_node.children {
                self.push_describing_text(child, false, false, &mut out);
            }
        } else {
            self.push_describing_text(content, false, false, &mut out);
        }
        let text = out.trim();
        (!text.is_empty()).then(|| Arc::from(text))
    }

    /// Whether the subtree of `key` is texts and views holding them only
    /// (the hint overlay a tooltip is counts as a view).
    fn plain_text(&self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        matches!(
            node.kind,
            Kind::View | Kind::Text | Kind::RawText | Kind::Overlay
        ) && node.children.iter().all(|&child| self.plain_text(child))
    }

    fn push_describing_text(&self, key: Key, inline: bool, hidden: bool, out: &mut String) {
        let node = &self.nodes[key as usize];
        let apart = |out: &mut String| {
            if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                out.push(' ');
            }
        };
        if matches!(node.kind, Kind::RawText) {
            out.push_str(&node.text);
            return;
        }
        if node.is_overlay() {
            return;
        }
        if let Some(a) = node.props.as_ref().map(|p| &p.accessibility) {
            if a.hidden && !hidden {
                return;
            }
            if let Some(label) = &a.label {
                if !inline {
                    apart(out);
                }
                out.push_str(label);
                return;
            }
        }
        let text = matches!(node.kind, Kind::Text);
        if text && !inline {
            apart(out);
        }
        if let Some(run) = self.folded_text(key) {
            out.push_str(run);
        }
        for &child in &node.children {
            self.push_describing_text(child, inline || text, hidden, out);
        }
    }

    fn apply_relations(&mut self, key: Key, resolved: Resolved, controls: &[NodeId]) {
        let node = &mut self.nodes[key as usize];
        let scroll_edge = node.props.as_ref().and_then(|p| p.scroll_edge_element);
        let a = node.props.as_ref().map(|p| &p.accessibility);
        let current = Resolved {
            active_descendant: a.and_then(|a| a.active_descendant),
            described_by: a.and_then(|a| a.described_by),
            description: resolved
                .description
                .as_ref()
                .map(|_| a.and_then(|a| a.description.clone())),
            label: resolved
                .label
                .as_ref()
                .map(|_| a.and_then(|a| a.label.clone())),
            scroll_edge,
        };
        let controls_equal = a.map_or(&[][..], |a| a.controls.as_slice()) == controls;
        if current == resolved && controls_equal {
            return;
        }
        let props = node.props.get_or_insert_default();
        props.scroll_edge_element = resolved.scroll_edge;
        let a = &mut props.accessibility;
        a.active_descendant = resolved.active_descendant;
        if !controls_equal {
            a.controls.clear();
            a.controls.extend_from_slice(controls);
        }
        a.described_by = resolved.described_by;
        if let Some(description) = resolved.description {
            a.description = description;
        }
        let relabelled = resolved.label.as_ref().is_some_and(|l| *l != a.label);
        if let Some(label) = resolved.label {
            a.label = label;
        }
        self.mark(key, dirty::VIEW_PROPS);
        // A terminal shows an icon button's name in its place.
        if relabelled {
            self.sync_grid_role(key);
        }
    }

    /// Forgets view `key`, being released.
    pub(super) fn release_relator(&mut self, key: Key) {
        self.relators.remove(key);
    }
}
