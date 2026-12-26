//! Overlays ([`crate::overlay`]): an `<overlay>` node stays where the app
//! put it (its parent's child for the reactive graph, events, lifetime,
//! inherited text styles), while its native view is in the root view
//! around it (the surface, or the nearest modal), above that root view's
//! own children and the overlays shown before it.
//!
//! Each commit [`Core::sync_overlays`] works out which overlays are shown
//! (every view around them is, and the overlays around them are) and in
//! which root view, and moves their native views there: one opened later
//! goes on top. An overlay is a layout root of its own, laid out in a box
//! the size of its root view (`position: fixed`), or with an anchor in the
//! room it is placed in (the root view's safe area less its `margin`: its
//! percentage sizes and insets are against that room), and placed against
//! its anchor when it has one ([`crate::overlay::place`]); it follows the
//! anchor as it moves ([`Core::place_overlays`], after the lists and scroll
//! offsets of the commit). The core also routes what dismissing
//! takes: presses outside (`onPressOutside`: the overlays watching them,
//! their anchors and root views listen to touches while they are shown)
//! and Escape / the back button (`onCancel`, to the top overlay listening
//! that no dialog is shown above, in the window the key is pressed in: a
//! binding of the root's table in each window showing one, and the root's
//! back listener while the main window shows one; a dialog above takes
//! them).
//! Closing is the app's (`nsh-base`'s components). A shown overlay's
//! content goes in the Tab order where the app put it, after the view
//! before it there ([`Core::order_overlays_for_tab`],
//! [`crate::ViewProps::tab_after`]), not after its root view's children.
//!
//! A hint overlay ([`OverlayConfig::hint`]) is shown by the core: its
//! anchor (its parent without one) listens to the pointer coming and going
//! while the overlay is in the view on a desktop; the pointer resting on it
//! for the hint's delay shows the hint (a task of the components' executor
//! wakes the engine then), the pointer leaving or pressing it hides it, as
//! GPUI's tooltips do. Once the pointer showed one, it moves on without
//! waiting: the pointer coming to an anchor within the hint's grace period
//! after it left one whose hint it showed, or while one it showed is still
//! in the view, shows it at once ([`Core::hint_skips_delay`],
//! `gpui-base`'s `TooltipDefaults` grace period, Radix's
//! `skipDelayDuration`); a press on an anchor ends the period, and the
//! focus starts none. In every idiom the focus the keyboard moved
//! shows it too, as WAI-ARIA's tooltips: the focus that Tab, an arrow, a
//! shortcut or the app's `focus()` after a key brought to its anchor (or
//! into it, outside an overlay, the nearest hint's) shows it at once until
//! the focus leaves ([`Core::focus_hints`]), by `focus-visible:`'s rule
//! ([`Core::focus_shows`]) without its exception for an input that edits.
//! A press, a tap or a click that brings the focus leaves the hint to the
//! pointer, as Radix's tooltips do: the press hid it, and it shows again
//! when the pointer comes back and rests, so nothing stays up once the
//! pointer left. A hint binds no key, as the desktops' tooltips take none:
//! Escape does with one shown what it does without it. The overlay hears
//! what it asks for (`Show`, `Dismiss`, with the [`HintReason`]), so a component owning it
//! (`nsh-base`'s `Tooltip`) can decide instead ([`OverlayConfig::open`]). An element's `tooltip` is a
//! hint overlay the core makes inside the element ([`Core::set_tooltip`]);
//! so is the one a text cut by its line limit shows all of itself in
//! (`cut_text.rs`).

use rustc_hash::FxHashMap;
use taffy::NodeId as LayoutId;

use super::{Core, Key, Kind, NO_KEY, definite};
use crate::{
    ContextMenuEvent, EventKind, EventPayload, NodeId, PayloadValue, PointerType, Prop, ROOT_ID,
    Tag, TextEngine, TouchEvent, TouchPhase,
    element::{
        HintReason,
        task::{Action, Task, act_after},
    },
    geometry::{Bounds, Point, Points, Size, point, px, rect},
    keymap::{KeyBinding, Keystroke, When},
    mount::MountItem,
    ops::{Op, OverlayProp},
    overlay::{
        HINT_DELAY, HINT_ENDLESS, HINT_GRACE_PERIOD, OverlayAnchor, OverlayConfig, Placed,
        Placement, TooltipContent, inset, place, place_fitted, place_fitted_on, place_on,
    },
    props::PointerEvents,
};

/// What the overlays have a node listen to (`Node::overlay_watched`).
pub(super) mod watch {
    /// Touches, for an overlay's `onPressOutside`.
    pub(in crate::core) const PRESS: u8 = 1;
    /// The pointer coming and going and touches, for a hint.
    pub(in crate::core) const HINT: u8 = 2;
    /// A root view an overlay watching presses is shown in: its platform
    /// view is told `onPressOutside`, so a secondary click outside the
    /// overlay only closes it ([`crate::input::ContextMenuTarget::Dismiss`]).
    pub(in crate::core) const HOST: u8 = 4;
    /// The pointer coming and going, for all of a text that can be cut
    /// (`cut_text.rs`).
    pub(in crate::core) const CUT: u8 = 8;
}

/// How far from its anchor an overlay whose platform places it may go, for
/// the core: nowhere near, so the core places it on its side as if nothing
/// were in the way and the platform keeps it on screen.
const PLACED_BY_PLATFORM_REACH: f32 = 1.0e6;

/// The room a root view's anchored overlays are shown in beyond it
/// ([`Core::set_root_overlay_area`], [`Core::set_root_overlay_room`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum OverlayRoom {
    /// Placed and flipped within this area, in the root view's coordinates.
    Area(Bounds<Points>),
    /// Laid out in this size and placed by the platform, which says where
    /// it went ([`Core::set_overlay_placed`]).
    PlacedByPlatform(Size<Points>),
}

/// Where the platform placed an overlay ([`Core::set_overlay_placed`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PlatformPlaced {
    /// The anchor it was placed against, in its root view's coordinates.
    anchor: Bounds<Points>,
    /// Its size then.
    size: Size<Points>,
    /// Its origin in its root view's coordinates.
    origin: Point<Points>,
    /// The side of the anchor it went on.
    placement: Placement,
}

/// The gap between an element and its `tooltip`, and the distance the
/// tooltip keeps from the safe area's edges.
const TOOLTIP_GAP: f32 = 4.0;

/// A hint's wait for the pointer to rest (dropping it cancels it).
pub(super) struct HintTimer(#[allow(dead_code)] Task<()>);

impl std::fmt::Debug for HintTimer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HintTimer")
    }
}

/// The nodes the core made for an element's `tooltip`.
#[derive(Debug, Clone, Copy)]
pub(super) struct CoreTooltip {
    /// The hint overlay, a child of the element.
    pub(super) overlay: NodeId,
    /// The element shown as the tooltip, inside the overlay (JS's).
    content: Option<NodeId>,
}

/// The binding id of Escape while an overlay listens to `onCancel`, in the
/// main window ([`crate::ROOT_ID`]): above any JS gives and any view's
/// ([`crate::element::keys::FIRST_ID`] counts up). The other windows'
/// count down from it by their root's id ([`escape_binding`]).
pub(super) const ESCAPE_BINDING: u32 = u32::MAX;

/// The binding id of Escape in window `window` (its root node), derived
/// from the window itself: a key the platform matched in a table since
/// replaced still names the window it was pressed in. Node ids count up
/// from [`crate::ROOT_ID`] and stay far below 2^31, and JS's binding ids
/// are below [`crate::element::keys::FIRST_ID`] (2^31) while the views'
/// count up from it, so these, counting down from `u32::MAX`, stay apart
/// from both (`Core::keymap` checks it in debug builds).
pub(super) fn escape_binding(window: NodeId) -> u32 {
    debug_assert!(window >= crate::ROOT_ID);
    ESCAPE_BINDING - (window - crate::ROOT_ID)
}

/// An overlay's own state.
#[derive(Debug)]
pub(super) struct OverlayState {
    /// It holds a drag source's preview (`OverlayProp::DragPreview`):
    /// hidden unless `drag_shown`, while the source is dragged
    /// (`drag.rs`).
    pub(super) drag_preview: bool,
    pub(super) drag_shown: bool,
    /// How it is placed.
    pub(super) config: OverlayConfig,
    /// A layout node the size of the root view, holding the overlay's as
    /// an absolutely placed child: what its insets and percentages are
    /// against.
    pub(super) wrapper: LayoutId,
    /// The root view its native view is in, while it is shown.
    pub(super) host: Option<NodeId>,
    /// Its logical ancestors are in the view, whether or not a hint's
    /// `open` state shows it yet.
    pub(super) in_view: bool,
    /// Where it was placed last, as `onPosition` reported it.
    pub(super) placed: Option<(Placed, Bounds<Points>)>,
    pub(super) native_anchor: Option<crate::overlay::PlacedAnchor>,
    /// The platform shows it beyond its root view
    /// ([`crate::ViewProps::beyond_root`]): it is anchored and placed in the
    /// area the platform gave that root view ([`Core::set_root_overlay_area`]).
    pub(super) beyond_root: bool,
    /// Where the platform placed it, when it places its root view's
    /// overlays itself ([`Core::set_overlay_placed`]): taken while its
    /// anchor and size are those it was placed for.
    pub(super) platform_placed: Option<PlatformPlaced>,
    /// The room the platform that places it had for it beside the anchor
    /// it was placed against, when that was less than its size (a list
    /// taller than the screen beside its trigger): laid out in it, and
    /// told it, while that anchor holds ([`Core::set_overlay_placed`]).
    pub(super) platform_room: Option<(Bounds<Points>, Size<Points>)>,
    /// The view it follows in the Tab order while it is shown
    /// ([`crate::ViewProps::tab_after`], [`Core::order_overlays_for_tab`]).
    pub(super) tab_after: Option<NodeId>,
    /// Internal (`OverlayProp::Trigger`): when `Some(node)`, only `node`
    /// (or nothing when `Some(None)`) counts as inside alongside the overlay
    /// for `onPressOutside`, instead of the placement anchor.
    pub(super) trigger: Option<Option<NodeId>>,
    /// Internal (`OverlayProp::PassSecondaryPress`): a press outside leaves
    /// it open, so a secondary click outside it is not only its.
    pub(super) pass_secondary_press: bool,
    /// Internal (`OverlayProp::Closing`): on its way out, it takes no
    /// Escape, back or presses outside.
    pub(super) closing: bool,
    /// Internal (`OverlayProp::EscapeOnly`): its `onCancel` hears Escape,
    /// not the back button.
    pub(super) escape_only: bool,
    /// Its `margin` was set: it keeps that from the edges, else the app's
    /// overlay margin ([`Core::set_snap_to_window_margin`]).
    pub(super) margin_set: bool,
    /// A hint: the pointer rested on its anchor, and has not left or
    /// pressed it since.
    pub(super) hinted: bool,
    /// A hint: the pointer is on its anchor, resting until it shows.
    pub(super) waiting: Option<HintTimer>,
    /// A hint: the focus is on its anchor, whatever brought it there.
    pub(super) focus_on: bool,
    /// A hint: the focus on its anchor shows it, the keyboard having
    /// brought it there (`Core::focus_by_keyboard`), and no press hid it
    /// since.
    pub(super) focus_shown: bool,
    /// A hint on a link of a text (a span, which has no frame of its own):
    /// where the pointer came over it, in its root view's coordinates,
    /// what it is placed against ([`Core::resolved_anchor`]).
    pub(super) pointer: Option<Point<Points>>,
    /// Its `cover` view's frame in it, once that was laid out, with the
    /// overlay's size and the view's frame in its parent then.
    pub(super) covered: Option<(Bounds<Points>, Size<Points>, Bounds<Points>)>,
    /// The room `onPosition` last told it (`available`), kept while it is
    /// hidden: an overlay whose max size along its side is still that room
    /// when shown again follows it ([`Core::natural_extent`]).
    pub(super) told: Option<Size<Points>>,
    /// Its extent along its side without the room it was told, measured
    /// once per layout while that room holds it ([`Core::natural_extent`]).
    pub(super) natural: Option<Points>,
    /// The max size it was last found held to, along its side: still that
    /// room's while the app has yet to take the newer one `told` carries
    /// (the core flipped it, and told it so, in the same commit).
    pub(super) held: Option<Points>,
    /// Monotonic creation/open sequence number preserving baseline
    /// `Core::overlays` z-order across O(1) swap-removals and slab key reuse.
    pub(super) order: u64,
    /// Slot in [`Core::overlays`] for O(1) swap-removal on release.
    pub(super) overlay_slot: usize,
    /// Slot in [`Overlays::near`] while `in_view` is true, for O(1) removal.
    pub(super) near_slot: Option<usize>,
    /// Slot in [`Overlays::active_hints`] while this hint is hovered, waiting,
    /// or focused, for O(1) removal.
    pub(super) active_hint_slot: Option<usize>,
    /// Explicit anchor node id registered in [`Overlays::explicit_anchors`].
    pub(super) explicit_anchor: Option<NodeId>,
    /// Explicit trigger node id registered in [`Overlays::explicit_anchors`].
    pub(super) explicit_trigger: Option<NodeId>,
}

impl OverlayState {
    /// A hint the pointer or the focus the keyboard moved shows.
    pub(super) fn hint_shown(&self) -> bool {
        self.hinted || self.focus_shown
    }

    /// Whether this hint currently tracks pointer hover, delay timer, or focus.
    fn is_active_hint(&self) -> bool {
        self.config.hint.is_some()
            && (self.hinted || self.waiting.is_some() || self.focus_on || self.focus_shown)
    }
}

/// What the overlays add to the native side: the nodes listening to
/// touches for `onPressOutside`, and whether Escape and back are taken.
#[derive(Debug, Default)]
pub(super) struct Overlays {
    /// The shown overlays and the other nodes listening to touches for
    /// them (their anchors and root views), checked by id (keys are
    /// reused).
    pub(super) watched: Vec<(Key, NodeId)>,
    /// The root views overlays watching presses are shown in.
    pub(super) hosts: Vec<(Key, NodeId)>,
    /// The windows (root nodes) showing an overlay that listens to
    /// `onCancel` with no dialog shown above its root view
    /// ([`Core::under_dialog`]), in id order: Escape is bound in each
    /// ([`escape_binding`]).
    pub(super) cancel: Vec<NodeId>,
    /// One of those in the main window ([`crate::ROOT_ID`]) hears the back
    /// button too (it is not `OverlayProp::EscapeOnly`): the root listens
    /// to it. Back goes to the main window only: the mobile surfaces have
    /// no other, and the desktops go back in a window of the app's own
    /// without the root's `onBackPress`.
    pub(super) back: bool,
    /// The window whose top overlay listening to `onCancel` the keyboard
    /// focus is inside, on a view whose `captureKeys` (or an enabled
    /// ancestor's within that overlay) takes Escape: the key is the
    /// content's, so the overlay does not bind it there (#2424).
    pub(super) escape_to_focus: Option<NodeId>,
    /// The anchors of the hints in the view listening to the pointer
    /// (desktops), checked by id.
    pub(super) hinting: Vec<(Key, NodeId)>,
    /// When the hints' grace period started: the pointer left an anchor
    /// whose hint it showed, in the view. `None`: none runs (a press on an
    /// anchor ended it).
    pub(super) grace_from: Option<crate::time::Instant>,
    /// The elements with a `tooltip`, by id: the nodes made for it.
    pub(super) tooltips: FxHashMap<NodeId, CoreTooltip>,
    /// The anchors of hints the pointer is on now: only an anchor with no
    /// hovered descendant anchor of its own shows its hint (a container's
    /// tooltip gives way to its child's, and comes back when the pointer
    /// leaves the child, or the child stops listening to it:
    /// [`Core::sync_hovered_anchors`]).
    pub(super) hovered_anchors: Vec<Key>,
    /// The cut text the pointer is on, with the hint made for it
    /// (`cut_text.rs`).
    pub(super) cut_text: Option<super::cut_text::CutText>,
    /// Elements whose tooltip content has not yet been checked for hint
    /// overlay adoption ([`Core::adopt_hint_tooltips`]).
    pub(super) unadopted_tooltips: Vec<NodeId>,
    /// What the overlays' hosts and in-view states are built from changed:
    /// they are worked out once, for every overlay, before the commit goes out.
    pub(super) hosts_dirty: bool,
    /// What the watched and/or hinting listener lists are built from changed.
    pub(super) listeners_dirty: bool,
    /// Whether `watched` / `hosts` / `cancel` / `back` need rebuilding from
    /// [`Self::shown_overlays`].
    pub(super) watch_dirty: bool,
    /// Whether `hinting` needs rebuilding from [`Self::near`].
    pub(super) hints_dirty: bool,
    /// How many overlays are shown (their host is some). Hidden hints,
    /// numerous in a document, are not walked to be placed.
    pub(super) shown: usize,
    /// Currently shown overlays (`state.host.is_some()`), in open order (the
    /// last opened on top).
    pub(super) shown_overlays: Vec<Key>,
    /// Hint overlays currently hovered, waiting on a delay timer, or focused.
    pub(super) active_hints: Vec<Key>,
    /// Explicit `OverlayAnchor::Node`/`Content`/`Beside` and `Trigger` node
    /// ids -> overlays referencing them.
    pub(super) explicit_anchors: FxHashMap<NodeId, Vec<Key>>,
    /// Overlays whose explicit anchor id was registered as an alias
    /// ([`Core::alias`]), so anchor lookup by canonical node key still finds
    /// them in O(1) when empty.
    pub(super) explicit_anchor_aliases: Vec<Key>,
    /// Overlays whose parent's view was made or given up: their hosts are
    /// worked out again, theirs alone, unless [`Self::hosts_dirty`] has
    /// every overlay's worked out. A scroll making rows with a hint each
    /// does not look at every hint of the document.
    pub(super) queued: Vec<Key>,
    /// The overlays in the view (`in_view`), in no order: what their
    /// listeners are built from (a shown overlay is in the view).
    pub(super) near: Vec<Key>,
    /// Monotonic sequence counter for [`OverlayState::order`].
    pub(super) next_order: u64,
}

impl<M: TextEngine> Core<M> {
    /// A new overlay node `key` with layout node `layout`: its wrapper.
    pub(super) fn overlay_made(&mut self, key: Key, layout: LayoutId) {
        let wrapper = self
            .layout
            .new_with_children(taffy::Style::default(), &[layout]);
        // A terminal sizes a box by its content unless told its explicit
        // size is its size: the wrapper's is its host's, the box the
        // overlay's room is measured in (without it, 0 rows, and the
        // overlay's content shrinks to a row apiece).
        self.layout.set_role(
            wrapper,
            super::terminal_layout::Role {
                sized: true,
                ..Default::default()
            },
        );
        let overlay_slot = self.overlays.len();
        let order = self.overlay_state.next_order;
        self.overlay_state.next_order += 1;
        if let Some(root) = self.nodes[key as usize].root.as_mut() {
            root.overlay = Some(Box::new(OverlayState {
                drag_preview: false,
                drag_shown: false,
                config: OverlayConfig::default(),
                wrapper,
                host: None,
                in_view: false,
                placed: None,
                native_anchor: None,
                beyond_root: false,
                platform_placed: None,
                platform_room: None,
                tab_after: None,
                trigger: None,
                pass_secondary_press: false,
                closing: false,
                escape_only: false,
                margin_set: false,
                hinted: false,
                waiting: None,
                focus_on: false,
                focus_shown: false,
                pointer: None,
                covered: None,
                told: None,
                natural: None,
                held: None,
                order,
                overlay_slot,
                near_slot: None,
                active_hint_slot: None,
                explicit_anchor: None,
                explicit_trigger: None,
            }));
        }
        self.overlays.push(key);
        self.adjust_subtree_overlays(key, 1);
        self.overlay_state.queued.push(key);
    }

    /// Updates `subtree_overlays` on `key` and every ancestor by `delta`.
    pub(super) fn adjust_subtree_overlays(&mut self, mut key: Key, delta: i32) {
        if delta == 0 {
            return;
        }
        while key != NO_KEY {
            let node = &mut self.nodes[key as usize];
            node.subtree_overlays = node.subtree_overlays.wrapping_add_signed(delta);
            key = node.parent;
        }
    }

    /// Queues `key` (if it is an overlay) or the nearest overlays inside
    /// `key`'s subtree, skipping branches with no overlays in O(1).
    pub(super) fn queue_subtree_overlays(&mut self, key: Key) {
        if self.nodes[key as usize].subtree_overlays == 0 {
            return;
        }
        if self.nodes[key as usize].is_overlay() {
            self.overlay_state.queued.push(key);
        } else {
            self.queue_overlays_in(key, true);
        }
    }

    /// Registers or unregisters an explicit anchor/trigger node id for `key`.
    fn add_explicit_anchor(&mut self, id: NodeId, key: Key) {
        let list = self.overlay_state.explicit_anchors.entry(id).or_default();
        if !list.contains(&key) {
            list.push(key);
        }
        if self.is_alias(id) && !self.overlay_state.explicit_anchor_aliases.contains(&key) {
            self.overlay_state.explicit_anchor_aliases.push(key);
        }
    }

    fn remove_explicit_anchor(&mut self, id: NodeId, key: Key) {
        if let Some(list) = self.overlay_state.explicit_anchors.get_mut(&id) {
            if let Some(pos) = list.iter().position(|&k| k == key) {
                list.swap_remove(pos);
            }
            if list.is_empty() {
                self.overlay_state.explicit_anchors.remove(&id);
            }
        }
    }

    /// Updates the explicit trigger id tracked for `key`.
    pub(super) fn set_overlay_trigger(&mut self, key: Key, trigger: Option<Option<NodeId>>) {
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        if state.trigger == trigger {
            return;
        }
        state.trigger = trigger;
        let old = state.explicit_trigger;
        let new = trigger.flatten();
        if old != new {
            state.explicit_trigger = new;
            let anchor = state.explicit_anchor;
            if let Some(id) = old
                && Some(id) != anchor
            {
                self.remove_explicit_anchor(id, key);
            }
            if let Some(id) = new {
                self.add_explicit_anchor(id, key);
            }
        }
        self.dirty_overlay_watch();
    }

    /// Notes that an explicit anchor or alias id `id` appeared or disappeared.
    pub(super) fn note_explicit_anchor_id(&mut self, id: NodeId, aliased: bool) {
        if self.overlay_state.explicit_anchors.is_empty() {
            return;
        }
        let Some(keys) = self.overlay_state.explicit_anchors.get(&id).cloned() else {
            return;
        };
        if aliased {
            for k in keys {
                if !self.overlay_state.explicit_anchor_aliases.contains(&k) {
                    self.overlay_state.explicit_anchor_aliases.push(k);
                }
            }
        }
        self.dirty_overlay_listeners();
    }

    /// Keeps `key` in [`Overlays::active_hints`] iff it is an active hint.
    fn sync_active_hint(&mut self, key: Key) {
        let Some(state) = self.overlay(key) else {
            return;
        };
        let active = state.is_active_hint();
        let slot = state.active_hint_slot;
        match (slot, active) {
            (None, true) => {
                let i = self.overlay_state.active_hints.len();
                self.overlay_state.active_hints.push(key);
                if let Some(state) = self.overlay_mut(key) {
                    state.active_hint_slot = Some(i);
                }
            }
            (Some(i), false) => {
                self.overlay_state.active_hints.swap_remove(i);
                if let Some(&moved) = self.overlay_state.active_hints.get(i)
                    && let Some(ms) = self.overlay_mut(moved)
                {
                    ms.active_hint_slot = Some(i);
                }
                if let Some(state) = self.overlay_mut(key) {
                    state.active_hint_slot = None;
                }
            }
            _ => {}
        }
    }

    /// Swaps `key` to the end of [`Core::overlays`] in O(1) when opened.
    fn move_overlay_to_top(&mut self, key: Key) {
        let Some(slot) = self.overlay(key).map(|s| s.overlay_slot) else {
            return;
        };
        let last = self.overlays.len().saturating_sub(1);
        if slot >= last {
            return;
        }
        self.overlays.swap(slot, last);
        let displaced = self.overlays[slot];
        if let Some(s) = self.overlay_mut(displaced) {
            s.overlay_slot = slot;
        }
        if let Some(s) = self.overlay_mut(key) {
            s.overlay_slot = last;
        }
    }

    /// What the overlays' hosts are built from changed. The next commit's
    /// one sync pass looks at every overlay again; marking it is O(1) even
    /// while a large subtree is inserted or moved node by node.
    pub(super) fn dirty_overlays(&mut self) {
        self.overlay_state.hosts_dirty = true;
        self.overlay_state.listeners_dirty = true;
        self.overlay_state.watch_dirty = true;
        self.overlay_state.hints_dirty = true;
    }

    /// What the overlay listener lists are built from changed without one
    /// overlay's own state necessarily changing (an anchor was created or
    /// went away, the platform idiom did).
    pub(super) fn dirty_overlay_listeners(&mut self) {
        self.overlay_state.listeners_dirty = true;
        self.overlay_state.watch_dirty = true;
        self.overlay_state.hints_dirty = true;
    }

    /// Only the shown-overlay watch lists (`watched`, `hosts`, `cancel`, `back`)
    /// changed; dormant hint anchors are untouched.
    pub(super) fn dirty_overlay_watch(&mut self) {
        self.overlay_state.listeners_dirty = true;
        self.overlay_state.watch_dirty = true;
    }

    /// Only the in-view hint anchor list (`hinting`) changed.
    pub(super) fn dirty_overlay_hints(&mut self) {
        self.overlay_state.listeners_dirty = true;
        self.overlay_state.hints_dirty = true;
    }

    /// The views whose `position: fixed` changed become overlays (laid out
    /// in their root view's box, shown above its children, as CSS places
    /// a fixed box against the viewport), or views in their parents again.
    pub(super) fn sync_fixed(&mut self) {
        if self.fixed_changed.is_empty() {
            return;
        }
        for (key, id) in std::mem::take(&mut self.fixed_changed) {
            let Some(node) = self.nodes.get(key as usize) else {
                continue;
            };
            if node.id != id {
                continue;
            }
            let parent = node.parent;
            let at = (parent != NO_KEY).then(|| {
                let siblings = &self.nodes[parent as usize].children;
                let i = siblings.iter().position(|&c| c == key).expect("child");
                let next = siblings.get(i + 1).map(|&c| self.nodes[c as usize].id);
                (self.nodes[parent as usize].id, next)
            });
            if self.fix_or_unfix(key)
                && let Some((parent, before)) = at
            {
                let _ = self.insert(parent, id, before);
            }
        }
    }

    /// Makes view `key` an overlay when its style says `position: fixed`,
    /// or a view again when it no longer does; whether it changed.
    pub(super) fn fix_or_unfix(&mut self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        let fixed = node.wants_fixed
            && !node.kind.is_root()
            && (node.layout.is_some() || node.kind == Kind::Text);
        if fixed == node.fixed_view {
            return false;
        }
        if fixed {
            self.fix_view(key);
        } else {
            self.unfix_view(key);
        }
        true
    }

    /// View `key` becomes an overlay of no anchor: out of its parent's
    /// layout and native view, shown by `sync_overlays` in its root view.
    fn fix_view(&mut self, key: Key) {
        if self.nodes[key as usize].parent != NO_KEY {
            self.unlink(key, true);
        }
        self.set_inline(key, false);
        let node = &mut self.nodes[key as usize];
        node.fixed_view = true;
        self.invalidate_parent_column(key);
        self.hit_epoch += 1;
        let node = &mut self.nodes[key as usize];
        node.root = Some(Box::default());
        let layout = node.layout.expect("a view has a layout");
        let style = self.layout.style(layout).clone();
        self.nodes[key as usize].rare_mut().base_layout = Some(Box::new(style));
        self.overlay_made(key, layout);
        self.sync_reclaim_self(key);
        self.sync_layout_style(key);
        self.uncull_subtree(key);
    }

    /// Overlay `key`, a view `position: fixed` made one, is a view again:
    /// out of its root view, laid out in its parent.
    fn unfix_view(&mut self, key: Key) {
        self.set_native_overlay_anchor(key, None);
        let (id, created) = (
            self.nodes[key as usize].id,
            self.nodes[key as usize].created,
        );
        let was_shown = self.overlay(key).is_some_and(|s| s.host.is_some());
        if was_shown && created {
            self.mount.push(MountItem::Remove { id });
        }
        if self.nodes[key as usize].parent != NO_KEY {
            self.unlink(key, false);
        }
        let layout = self.nodes[key as usize]
            .layout
            .expect("a view has a layout");
        let state = self.nodes[key as usize]
            .root
            .as_mut()
            .and_then(|r| r.overlay.take());
        if let Some(state) = state {
            self.layout.remove_child(state.wrapper, layout);
            self.overlay_released(key, &state);
        }
        self.adjust_subtree_overlays(key, -1);
        self.queue_overlays_in(key, true);
        let node = &mut self.nodes[key as usize];
        node.fixed_view = false;
        self.invalidate_parent_column(key);
        self.hit_epoch += 1;
        let node = &mut self.nodes[key as usize];
        node.root = None;
        if let Some(base) = node.rare().base_layout.as_deref() {
            self.layout.set_style(layout, base.clone());
        }
        if !node.kind.derives_layout()
            && let Some(rare) = node.rare.as_deref_mut()
        {
            rare.base_layout = None;
        }
        self.sync_reclaim_self(key);
        self.needs_layout = true;
    }

    /// Overlay `key` is released: forgets it in O(1) via back-indexes and
    /// drops its wrapper (its own layout node is gone already).
    pub(super) fn overlay_released(&mut self, key: Key, state: &OverlayState) {
        let shown = state.host.is_some();
        if shown {
            self.overlay_state.shown -= 1;
            self.overlay_state.shown_overlays.retain(|&k| k != key);
            self.dirty_overlay_watch();
        }
        let slot = state.overlay_slot;
        if slot < self.overlays.len() && self.overlays[slot] == key {
            self.overlays.swap_remove(slot);
            if let Some(&moved) = self.overlays.get(slot)
                && let Some(ms) = self.overlay_mut(moved)
            {
                ms.overlay_slot = slot;
            }
        }
        if let Some(near_slot) = state.near_slot {
            if near_slot < self.overlay_state.near.len()
                && self.overlay_state.near[near_slot] == key
            {
                self.overlay_state.near.swap_remove(near_slot);
                if let Some(&moved) = self.overlay_state.near.get(near_slot)
                    && let Some(ms) = self.overlay_mut(moved)
                {
                    ms.near_slot = Some(near_slot);
                }
            }
            if state.config.hint.is_some() {
                self.dirty_overlay_hints();
            }
        }
        if let Some(active_slot) = state.active_hint_slot
            && active_slot < self.overlay_state.active_hints.len()
            && self.overlay_state.active_hints[active_slot] == key
        {
            self.overlay_state.active_hints.swap_remove(active_slot);
            if let Some(&moved) = self.overlay_state.active_hints.get(active_slot)
                && let Some(ms) = self.overlay_mut(moved)
            {
                ms.active_hint_slot = Some(active_slot);
            }
        }
        if let Some(id) = state.explicit_anchor {
            self.remove_explicit_anchor(id, key);
        }
        if let Some(id) = state.explicit_trigger
            && Some(id) != state.explicit_anchor
        {
            self.remove_explicit_anchor(id, key);
        }
        if !self.overlay_state.explicit_anchor_aliases.is_empty()
            && let Some(pos) = self
                .overlay_state
                .explicit_anchor_aliases
                .iter()
                .position(|&k| k == key)
        {
            self.overlay_state.explicit_anchor_aliases.swap_remove(pos);
        }
        self.layout.remove(state.wrapper);
    }

    /// Shows drag preview overlay `key` (`drag.rs`), or hides it.
    pub(super) fn set_drag_preview_shown(&mut self, key: Key, shown: bool) {
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        if state.drag_shown == shown {
            return;
        }
        state.drag_shown = shown;
        state.placed = None;
        self.overlay_state.queued.push(key);
        self.needs_layout = true;
    }

    /// The `OverlayProp::DragPreview` mark of overlay `key`.
    pub(super) fn set_drag_preview_mark(&mut self, key: Key, mark: bool) {
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        if state.drag_preview == mark {
            return;
        }
        state.drag_preview = mark;
        state.placed = None;
        self.overlay_state.queued.push(key);
        self.needs_layout = true;
    }

    /// Node `id` is released: the nodes made for its `tooltip` go with it.
    pub(super) fn tooltip_released(&mut self, id: NodeId) {
        if let Some(made) = self.overlay_state.tooltips.remove(&id) {
            self.release_tooltip(made);
        }
    }

    /// Whether `key` is the overlay of an element's `tooltip`, or another
    /// hint overlay inside an element (a Rust `tooltip`, a link's URL hint
    /// of `nsh-base`): not one of its children for its classes (`first:`,
    /// `last:`, ...).
    pub(super) fn is_tooltip_overlay(&self, key: Key) -> bool {
        let node = &self.nodes[key as usize];
        node.is_overlay()
            && node.parent != NO_KEY
            && (self.overlay(key).is_some_and(|s| s.config.hint.is_some())
                || self
                    .overlay_state
                    .tooltips
                    .get(&self.nodes[node.parent as usize].id)
                    .is_some_and(|t| t.overlay == node.id))
    }

    pub(super) fn overlay(&self, key: Key) -> Option<&OverlayState> {
        self.nodes
            .get(key as usize)?
            .root
            .as_ref()
            .and_then(|r| r.overlay.as_deref())
    }

    pub(super) fn overlay_mut(&mut self, key: Key) -> Option<&mut OverlayState> {
        self.nodes
            .get_mut(key as usize)?
            .root
            .as_mut()
            .and_then(|r| r.overlay.as_deref_mut())
    }

    /// Changes how overlay `key` is placed.
    pub(super) fn set_overlay_config(&mut self, key: Key, f: impl FnOnce(&mut OverlayConfig)) {
        let mut changed = false;
        let mut anchor_change = None;
        let mut hint_changed = false;
        let mut was_shown = false;
        let mut was_in_view = false;
        if let Some(state) = self.overlay_mut(key) {
            let before = state.config;
            f(&mut state.config);
            changed = state.config != before;
            if changed {
                let old_anchor = state.explicit_anchor;
                let new_anchor = anchor_node(state);
                if old_anchor != new_anchor {
                    state.explicit_anchor = new_anchor;
                    anchor_change = Some((old_anchor, new_anchor, state.explicit_trigger));
                }
                hint_changed =
                    before.hint != state.config.hint || before.anchor != state.config.anchor;
                was_shown = state.host.is_some();
                was_in_view = state.in_view;
                state.placed = None;
                // Placed again with its size, or laid out again (no anchor:
                // its insets place it).
                if let Some(root) = self.nodes[key as usize].root.as_mut() {
                    root.laid_out = None;
                }
                self.needs_layout = true;
            }
        }
        if let Some((old_anchor, new_anchor, trigger)) = anchor_change {
            if let Some(id) = old_anchor
                && Some(id) != trigger
            {
                self.remove_explicit_anchor(id, key);
            }
            if let Some(id) = new_anchor {
                self.add_explicit_anchor(id, key);
            }
        }
        if changed {
            self.sync_active_hint(key);
            self.overlay_state.queued.push(key);
            if hint_changed && was_in_view {
                self.dirty_overlay_hints();
            }
            if was_shown {
                self.dirty_overlay_watch();
            }
        }
    }

    /// The first overlay shown in root view `parent`: the native sibling
    /// its own children go below.
    pub(super) fn first_overlay_in(&self, parent: Key) -> Option<NodeId> {
        // Only the root view and a modal show overlays (`overlay_host`):
        // the views made in any other are not looked up among all the
        // overlays, which are as many as a document's links (their hints).
        if parent != self.root && self.nodes[parent as usize].kind != Kind::Modal {
            return None;
        }
        let id = self.nodes[parent as usize].id;
        self.overlay_state.shown_overlays.iter().find_map(|&k| {
            self.placing(1);
            (self.overlay(k)?.host == Some(id)).then(|| self.nodes[k as usize].id)
        })
    }

    /// The root view overlay `key` is shown in, or `None` while it is not
    /// shown: a view around it is not (out of the tree, its native view
    /// not made, `display: none`), or the overlay around it is not.
    fn overlay_host(&self, key: Key) -> Option<Key> {
        let mut modal = None;
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            if k == self.root {
                return Some(modal.unwrap_or(self.root));
            }
            let n = &self.nodes[k as usize];
            if let Some(layout) = n.layout {
                if !n.created {
                    return None;
                }
                let hidden = self.layout.displays_none(layout);
                if hidden && !n.is_overlay() {
                    return None;
                }
            }
            match n.kind {
                Kind::Modal if modal.is_none() => modal = Some(k),
                _ if n.is_overlay() => {
                    // Shown in its root view, which is this one's unless a
                    // modal is between them.
                    let host = self.overlay(k)?.host?;
                    return Some(modal.unwrap_or(self.key(host).ok()?));
                }
                _ => {}
            }
            k = n.parent;
        }
        None
    }

    /// Whether `key`'s logical ancestors are in the view right now. Before
    /// this commit's overlay sync runs, the cached state is the last
    /// commit's: read the current tree instead.
    fn overlay_is_in_view(&self, key: Key) -> bool {
        if self.overlay_state.hosts_dirty || !self.overlay_state.queued.is_empty() {
            self.overlay_in_view_live(key)
        } else {
            self.overlay(key).is_some_and(|s| s.in_view)
        }
    }

    /// `overlay_is_in_view` against the current tree, before this commit's
    /// depth-ordered sync has given the overlay ancestors their new hosts.
    fn overlay_in_view_live(&self, key: Key) -> bool {
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            if k == self.root {
                return true;
            }
            let n = &self.nodes[k as usize];
            if let Some(layout) = n.layout
                && (!n.created || (self.layout.displays_none(layout) && !n.is_overlay()))
            {
                return false;
            }
            if n.is_overlay() {
                let Some(state) = self.overlay(k) else {
                    return false;
                };
                if state.config.hint.is_some() && !state.config.open.unwrap_or(state.hint_shown()) {
                    return false;
                }
                if state.drag_preview && !state.drag_shown {
                    return false;
                }
                return self.overlay_in_view_live(k);
            }
            k = n.parent;
        }
        false
    }

    /// The overlays around `key`.
    fn overlay_depth(&self, key: Key) -> u32 {
        let mut depth = 0;
        let mut k = self.nodes[key as usize].parent;
        while k != NO_KEY {
            if self.nodes[k as usize].is_overlay() {
                depth += 1;
            }
            k = self.nodes[k as usize].parent;
        }
        depth
    }

    /// Shows the overlays whose views around them are shown, in their root
    /// views, and hides the others (and the hints the pointer has not
    /// asked for); then what they listen to. Commits that changed nothing
    /// they are built from skip both passes in O(1); one that did looks at
    /// every overlay once, however many nodes the change touched. Views
    /// made or given up (a scroll's rows) look at the overlays in them
    /// alone (`queued`), and the listeners at those in the view (`near`).
    pub(super) fn sync_overlays(&mut self) {
        self.sync_cut_text();
        if self.overlays.is_empty() {
            self.overlay_state.hosts_dirty = false;
            self.overlay_state.queued.clear();
            let need_watch = self.overlay_state.watch_dirty
                || !self.overlay_state.watched.is_empty()
                || !self.overlay_state.hosts.is_empty()
                || !self.overlay_state.cancel.is_empty()
                || self.overlay_state.back;
            let need_hints =
                self.overlay_state.hints_dirty || !self.overlay_state.hinting.is_empty();
            if need_watch || need_hints || self.overlay_state.listeners_dirty {
                self.overlay_state.watch_dirty |= need_watch;
                self.overlay_state.hints_dirty |= need_hints;
                self.sync_overlay_listeners();
            }
            self.overlay_state.listeners_dirty = false;
            self.overlay_state.watch_dirty = false;
            self.overlay_state.hints_dirty = false;
            return;
        }
        if !self.overlay_state.hosts_dirty {
            self.sync_queued_overlays();
        }
        if !self.overlay_state.hosts_dirty
            && !self.overlay_state.listeners_dirty
            && !self.overlay_state.watch_dirty
            && !self.overlay_state.hints_dirty
        {
            return;
        }
        // The overlays around one first: theirs say where it goes.
        if !self.overlay_state.unadopted_tooltips.is_empty() {
            self.adopt_hint_tooltips();
        }
        let sync_hosts = std::mem::take(&mut self.overlay_state.hosts_dirty);
        if sync_hosts {
            let mut order: Vec<(u32, u64, Key)> = self
                .overlays
                .iter()
                .map(|&k| {
                    (
                        self.overlay_depth(k),
                        self.overlay(k).map_or(0, |s| s.order),
                        k,
                    )
                })
                .collect();
            order.sort_unstable_by_key(|&(depth, seq, _)| (depth, seq));
            for (_, _, key) in order {
                self.sync_overlay_host(key);
            }
            self.overlay_state.watch_dirty = true;
            self.overlay_state.hints_dirty = true;
        }
        let sync_listeners = std::mem::take(&mut self.overlay_state.listeners_dirty)
            || self.overlay_state.watch_dirty
            || self.overlay_state.hints_dirty;
        if sync_hosts || sync_listeners {
            self.sync_overlay_listeners();
            self.sync_hovered_anchors();
        }
        // Making a shown overlay's view, and hiding a hint that went out of
        // the view, are part of this pass: the flags they raise again are
        // not a reason for another one.
        self.overlay_state.hosts_dirty = false;
        self.overlay_state.listeners_dirty = false;
        self.overlay_state.watch_dirty = false;
        self.overlay_state.hints_dirty = false;
        self.overlay_state.queued.clear();
    }

    /// Works out the hosts of the overlays queued as views around them were
    /// made or given up, and of the overlays in those whose host changed;
    /// their listeners when one changed.
    fn sync_queued_overlays(&mut self) {
        if self.overlay_state.queued.is_empty() && self.overlay_state.unadopted_tooltips.is_empty()
        {
            return;
        }
        if !self.overlay_state.unadopted_tooltips.is_empty() {
            self.adopt_hint_tooltips();
        }
        // Outer ones first: expand nested overlays inside queued overlays
        // before sorting by depth so independent chains still open strictly
        // outer-before-inner across the whole commit.
        while !self.overlay_state.queued.is_empty() {
            let mut queued = std::mem::take(&mut self.overlay_state.queued);
            let mut expand = std::mem::take(&mut self.overlay_scratch);
            expand.clear();
            for &k in &queued {
                // A deferred detach leaves released keys in `children` until
                // the flush. Indexing one panics (`invalid key`).
                let count = {
                    let Some(node) = self.nodes.get(k as usize) else {
                        continue;
                    };
                    if node.subtree_overlays <= u32::from(node.is_overlay()) {
                        continue;
                    }
                    node.children.len()
                };
                for i in 0..count {
                    let c = self.nodes[k as usize].children[i];
                    if self.own_child(k, c) && self.nodes[c as usize].subtree_overlays > 0 {
                        expand.push(c);
                    }
                }
            }
            while let Some(k) = expand.pop() {
                let (is_overlay, nested, count) = {
                    let Some(node) = self.nodes.get(k as usize) else {
                        continue;
                    };
                    (
                        node.is_overlay(),
                        node.subtree_overlays > u32::from(node.is_overlay()),
                        node.children.len(),
                    )
                };
                if is_overlay {
                    queued.push(k);
                }
                if nested {
                    for i in 0..count {
                        let c = self.nodes[k as usize].children[i];
                        if self.own_child(k, c) && self.nodes[c as usize].subtree_overlays > 0 {
                            expand.push(c);
                        }
                    }
                }
            }
            self.overlay_scratch = expand;
            if queued.len() > 1 {
                queued.sort_unstable();
                queued.dedup();
            }
            if queued.len() == 1 {
                let key = queued[0];
                if self.overlay(key).is_some() {
                    let before = self.overlay(key).map(|s| (s.host, s.in_view));
                    self.sync_overlay_host(key);
                    if self.overlay(key).map(|s| (s.host, s.in_view)) != before {
                        self.queue_overlays_in(key, true);
                    }
                }
                continue;
            }
            let mut order: Vec<(u32, u64, Key)> = queued
                .iter()
                .filter(|&&k| self.overlay(k).is_some())
                .map(|&k| {
                    (
                        self.overlay_depth(k),
                        self.overlay(k).map_or(0, |s| s.order),
                        k,
                    )
                })
                .collect();
            order.sort_unstable_by_key(|&(depth, seq, _)| (depth, seq));
            for (_, _, key) in order {
                let before = self.overlay(key).map(|s| (s.host, s.in_view));
                self.sync_overlay_host(key);
                if self.overlay(key).map(|s| (s.host, s.in_view)) != before {
                    self.queue_overlays_in(key, true);
                }
            }
        }
    }

    /// Queues the overlays in `key`'s subtree, not those in them (their
    /// hosts are in these, queued as these change). Not `through_views`:
    /// not those in the views in it either, whose own views, made, queue
    /// them (a made view's spans have none).
    pub(super) fn queue_overlays_in(&mut self, key: Key, through_views: bool) {
        let node = &self.nodes[key as usize];
        let own = u32::from(node.is_overlay());
        if node.subtree_overlays <= own {
            return;
        }
        let mut stack = std::mem::take(&mut self.overlay_scratch);
        stack.clear();
        // Only its own children: a deferred detach leaves released ones
        // listed ([`Core::own_child`]).
        for &c in &self.nodes[key as usize].children {
            if self.own_child(key, c) && self.nodes[c as usize].subtree_overlays > 0 {
                stack.push(c);
            }
        }
        while let Some(k) = stack.pop() {
            let node = &self.nodes[k as usize];
            if node.is_overlay() {
                self.overlay_state.queued.push(k);
            } else if through_views || node.layout.is_none() {
                for &c in &node.children {
                    if self.own_child(k, c) && self.nodes[c as usize].subtree_overlays > 0 {
                        stack.push(c);
                    }
                }
            }
        }
        self.overlay_scratch = stack;
    }

    /// Works out overlay `key`'s host again and moves its native view when
    /// it changed.
    fn sync_overlay_host(&mut self, key: Key) {
        self.scrolling();
        if self.overlay(key).is_none() {
            return;
        }
        let in_view_target = self.overlay_host(key);
        let mut target = in_view_target;
        let in_view = in_view_target.is_some();
        let is_hint = self
            .overlay(key)
            .is_some_and(|state| state.config.hint.is_some());
        if is_hint {
            if !in_view {
                // Out of the view: the pointer starts again.
                self.unhint(key);
            }
            let state = self.overlay(key).expect("overlay");
            if !state.config.open.unwrap_or(state.hint_shown()) {
                target = None;
            }
        }
        // A drag preview shows while its source is dragged.
        if self
            .overlay(key)
            .is_some_and(|state| state.drag_preview && !state.drag_shown)
        {
            target = None;
        }
        let target_id = target.map(|h| self.nodes[h as usize].id);
        let Some(state) = self.overlay(key) else {
            return;
        };
        let current = state.host;
        if current != target_id {
            let id = self.nodes[key as usize].id;
            if current.is_some() && target_id.is_none() && self.layout.grid().is_none() {
                self.set_native_overlay_anchor(key, None);
            }
            if let Some(old) = current
                && self.key(old).is_ok_and(|h| self.nodes[h as usize].created)
                && self.nodes[key as usize].created
            {
                self.mount.push(MountItem::Remove { id });
            }
            match (current.is_some(), target_id.is_some()) {
                (false, true) => {
                    self.overlay_state.shown += 1;
                    self.overlay_state.shown_overlays.push(key);
                }
                (true, false) => {
                    self.overlay_state.shown -= 1;
                    self.overlay_state.shown_overlays.retain(|&k| k != key);
                }
                (true, true) => {
                    self.overlay_state.shown_overlays.retain(|&k| k != key);
                    self.overlay_state.shown_overlays.push(key);
                }
                (false, false) => {}
            }
            self.dirty_overlay_watch();
            let state = self.overlay_mut(key).expect("overlay");
            state.host = target_id;
            state.placed = None;
            state.platform_placed = None;
            state.platform_room = None;
            if let Some(host) = target_id {
                self.ensure_created(key);
                self.mount.push(MountItem::Insert {
                    parent: host,
                    child: id,
                    before: None,
                });
                // Its native parent is this host; its logical ancestry may
                // need the override.
                self.key_ancestry_dirty = true;
                if let Some(root) = self.nodes[key as usize].root.as_mut() {
                    root.laid_out = None;
                }
                self.needs_layout = true;
                self.tab_places_stale = true;
                // Opened last, on top: bump sequence order and keep the latest
                // opened at the end of `overlays`.
                let next = self.overlay_state.next_order;
                self.overlay_state.next_order += 1;
                if let Some(state) = self.overlay_mut(key) {
                    state.order = next;
                }
                self.move_overlay_to_top(key);
            }
        }
        let in_view_changed = self
            .overlay(key)
            .is_some_and(|state| state.in_view != in_view);
        if in_view_changed {
            let old_slot = self.overlay_mut(key).and_then(|s| {
                s.in_view = in_view;
                s.near_slot.take()
            });
            if in_view {
                let slot = self.overlay_state.near.len();
                self.overlay_state.near.push(key);
                if let Some(state) = self.overlay_mut(key) {
                    state.near_slot = Some(slot);
                }
            } else if let Some(slot) = old_slot
                && slot < self.overlay_state.near.len()
                && self.overlay_state.near[slot] == key
            {
                self.overlay_state.near.swap_remove(slot);
                if let Some(&moved) = self.overlay_state.near.get(slot)
                    && let Some(ms) = self.overlay_mut(moved)
                {
                    ms.near_slot = Some(slot);
                }
            }
            if is_hint {
                self.dirty_overlay_hints();
                self.set_hint_name(key, in_view);
            }
        }
    }

    /// Finds again which shown overlays need a keyboard ancestry override
    /// ([`crate::ViewProps::key_parent`]): their native parent is their
    /// root view, while a listener or capture rule on their logical
    /// ancestry must still hear keys. Runs when a key rule or an overlay
    /// changed, not per key; an ordinary app's overlays keep `None`.
    pub(super) fn sync_key_parents(&mut self) {
        for index in 0..self.overlay_state.shown_overlays.len() {
            let key = self.overlay_state.shown_overlays[index];
            let logical = self.nodes[key as usize].parent;
            let desired = (logical != NO_KEY)
                .then(|| self.nodes[logical as usize].id)
                .filter(|parent| self.logical_key_interest(*parent));
            if self.nodes[key as usize].rare().key_parent == desired {
                continue;
            }
            self.nodes[key as usize].set_rare(desired, |r| &mut r.key_parent);
            self.mark(key, super::dirty::VIEW_PROPS);
        }
    }

    /// Publishes an unfocused key target only when its path has a listener or
    /// capture rule. With neither, the backend can use the window root.
    pub(super) fn sync_key_contents(&mut self) {
        let changes: Vec<_> = std::iter::once(self.root)
            .chain(
                self.window_ids
                    .values()
                    .filter_map(|&(id, _)| self.key(id).ok()),
            )
            .filter_map(|key| {
                let start = self.key_start(key);
                let desired = (start != key)
                    .then(|| self.nodes[start as usize].id)
                    .filter(|&id| self.logical_key_interest(id));
                let mounted = self.nodes[key as usize]
                    .props
                    .as_ref()
                    .and_then(|props| props.key_content);
                (mounted != desired).then_some((key, desired))
            })
            .collect();
        for (key, desired) in changes {
            self.nodes[key as usize]
                .props
                .get_or_insert_default()
                .key_content = desired;
            self.mark(key, super::dirty::VIEW_PROPS);
        }
    }

    /// Whether `id` or an ancestor in the logical tree has a key listener
    /// or a capture rule. Disabled views still count: a native adapter skips
    /// them itself, and a stale override changes no behavior.
    fn logical_key_interest(&self, id: NodeId) -> bool {
        let Ok(mut key) = self.key(id) else {
            return false;
        };
        let window = self.key_window(key);
        loop {
            let node = &self.nodes[key as usize];
            if node.mounted_events().contains(EventKind::KeyDown)
                || node.mounted_events().contains(EventKind::KeyUp)
                || node
                    .props
                    .as_ref()
                    .is_some_and(|p| !p.key_capture.is_none())
            {
                return true;
            }
            if node.id == window || node.parent == NO_KEY {
                return false;
            }
            key = node.parent;
        }
    }

    /// The touches and keys the shown overlays need, and the pointer the
    /// anchors of the hints in the view follow.
    fn sync_overlay_listeners(&mut self) {
        let do_watch = std::mem::take(&mut self.overlay_state.watch_dirty);
        let do_hints = std::mem::take(&mut self.overlay_state.hints_dirty);
        if do_watch {
            let mut watched: Vec<(Key, NodeId)> = Vec::new();
            let mut hosts: Vec<(Key, NodeId)> = Vec::new();
            let mut cancel: Vec<NodeId> = Vec::new();
            let mut back = false;
            let dialogs = if self.overlay_state.shown_overlays.is_empty() {
                Vec::new()
            } else {
                self.shown_dialogs()
            };
            let watching = self.overlay_state.shown_overlays.iter().any(|&k| {
                self.overlay(k)
                    .is_some_and(|s| s.host.is_some() && !s.closing)
                    && self.nodes[k as usize]
                        .events
                        .contains(EventKind::PressOutside)
            });
            for &key in &self.overlay_state.shown_overlays {
                let Some(state) = self.overlay(key) else {
                    continue;
                };
                let Some(host) = state.host else { continue };
                let node = &self.nodes[key as usize];
                let cancels = node.events.contains(EventKind::Cancel)
                    && !state.closing
                    && !self.under_dialog(&dialogs, host);
                if cancels {
                    let window = self.window_of(key);
                    if !cancel.contains(&window) {
                        cancel.push(window);
                    }
                    back |= window == crate::ROOT_ID && !state.escape_only;
                }
                if !watching {
                    continue;
                }
                // Every shown overlay, so a press in one inside a watching one
                // tells where it is.
                watched.push((key, node.id));
                if node.events.contains(EventKind::PressOutside) && !state.closing {
                    if !state.pass_secondary_press
                        && let Ok(k) = self.key(host)
                    {
                        hosts.push((k, host));
                    }
                    for id in [Some(host), outside_node(state)].into_iter().flatten() {
                        if let Ok(k) = self.key(id) {
                            watched.push((k, self.nodes[k as usize].id));
                        }
                    }
                }
            }
            watched.sort_unstable();
            watched.dedup();
            let old = std::mem::take(&mut self.overlay_state.watched);
            self.rewatch(&old, &watched, watch::PRESS);
            self.overlay_state.watched = watched;
            hosts.sort_unstable();
            hosts.dedup();
            let old = std::mem::take(&mut self.overlay_state.hosts);
            self.rewatch(&old, &hosts, watch::HOST);
            self.overlay_state.hosts = hosts;
            cancel.sort_unstable();
            if cancel != self.overlay_state.cancel {
                self.overlay_state.cancel = cancel;
                // The root's table is made again.
                self.components.executor.keys.borrow_mut().changed = true;
            }
            if back != self.overlay_state.back {
                self.overlay_state.back = back;
                // The root's back listener is made again.
                self.components.executor.back.borrow_mut().changed = true;
            }
        }
        if do_hints {
            // Hints only follow a pointer (the desktops).
            let mut hinting: Vec<(Key, NodeId)> = Vec::new();
            if self
                .components
                .environment
                .idiom
                .desktop_on(self.components.environment.os)
            {
                for &key in &self.overlay_state.near {
                    let in_view = self
                        .overlay(key)
                        .is_some_and(|state| state.in_view && state.config.hint.is_some());
                    if !in_view {
                        continue;
                    }
                    if let Some(k) = self.hint_anchor(key) {
                        hinting.push((k, self.nodes[k as usize].id));
                        // A link of a text: its block listens to touches, so a
                        // press on the link hides the hint. A span is not
                        // watched yet the first time (`is_text_span`, not
                        // `is_link_span`): watching it is what makes it one.
                        if self.is_text_span(k)
                            && let Some(block) = self.framed(k)
                        {
                            hinting.push((block, self.nodes[block as usize].id));
                        }
                    }
                }
                hinting.sort_unstable();
                hinting.dedup();
            }
            let old = std::mem::take(&mut self.overlay_state.hinting);
            self.rewatch(&old, &hinting, watch::HINT);
            self.overlay_state.hinting = hinting;
        }
    }

    /// The nodes of `old` not in `new` stop listening for `bit`, those of
    /// `new` not in `old` start. A link of a text listens through its text
    /// block's links ([`crate::text::TextLink::events`]): the block is
    /// merged again.
    ///
    /// Both lists are sorted and hold each node once
    /// ([`Self::sync_overlay_listeners`]). On a desktop the hints' list holds
    /// an anchor for each link of a document in the view: the lists are
    /// walked side by side, not each searched for the other's nodes.
    fn rewatch(&mut self, old: &[(Key, NodeId)], new: &[(Key, NodeId)], bit: u8) {
        debug_assert!(old.is_sorted() && new.is_sorted());
        if old == new {
            self.watching(old.len());
            return;
        }
        let (mut i, mut j) = (0, 0);
        loop {
            self.watching(1);
            let (start, (k, id)) = match (old.get(i), new.get(j)) {
                (Some(&a), Some(&b)) if a == b => {
                    i += 1;
                    j += 1;
                    continue;
                }
                (Some(&a), Some(&b)) if b < a => {
                    j += 1;
                    (true, b)
                }
                (Some(&a), _) => {
                    i += 1;
                    (false, a)
                }
                (None, Some(&b)) => {
                    j += 1;
                    (true, b)
                }
                (None, None) => break,
            };
            if start {
                self.nodes[k as usize].overlay_watched |= bit;
            } else if self.nodes.get(k as usize).is_some_and(|n| n.id == id) {
                self.nodes[k as usize].overlay_watched &= !bit;
            } else {
                // Released since: its key may be another node's now.
                continue;
            }
            self.mark(k, super::dirty::EVENTS);
            if self.nodes[k as usize].inline {
                self.mark_text_block(k);
            }
        }
    }

    /// `n` more watched nodes looked at to tell what starts and stops
    /// listening ([`super::components::Components::watch_work`]).
    #[cfg(test)]
    fn watching(&self, n: usize) {
        let work = &self.components.watch_work;
        work.set(work.get() + n);
    }

    #[cfg(not(test))]
    #[inline(always)]
    fn watching(&self, _n: usize) {}

    /// What hint overlay `key` is placed against and whose pointer it
    /// follows: its anchor, else its parent when that is a span of a text
    /// (a link, pressable or not: once its hint watches it, the platforms
    /// report the pointer coming over its characters and leaving them),
    /// else the nearest view around it with a frame.
    fn hint_anchor(&self, key: Key) -> Option<Key> {
        match self.overlay(key)?.config.anchor {
            OverlayAnchor::Node(id)
            | OverlayAnchor::Content(id)
            | OverlayAnchor::Beside { node: id, .. } => self.key(id).ok(),
            OverlayAnchor::Point(_) | OverlayAnchor::Bounds(_) => None,
            OverlayAnchor::None => {
                let parent = self.nodes[key as usize].parent;
                // Any span, watched or not yet: the watch that makes it a
                // link of its text ([`Self::is_link_span`]) comes from
                // this answer.
                if parent != NO_KEY && self.is_text_span(parent) {
                    return Some(parent);
                }
                self.framed(parent)
            }
        }
    }

    /// Whether `key` is a nested span of a text, with no frame of its own.
    pub(super) fn is_text_span(&self, key: Key) -> bool {
        let n = &self.nodes[key as usize];
        n.kind == Kind::Text && n.inline && n.layout.is_none()
    }

    /// Whether `key` is a link of a text (`AttributedText::links`): a
    /// nested span taking presses, or one a hint watches (a `RichEditor`'s
    /// link mark, whose presses are the editor's: it only hears the
    /// pointer come and go).
    fn is_link_span(&self, key: Key) -> bool {
        let n = &self.nodes[key as usize];
        self.is_text_span(key)
            && (super::pressable(n.events) || n.overlay_watched & watch::HINT != 0)
    }

    /// `key` itself, or the nearest view around it, with a frame (a link
    /// span's text block).
    fn framed(&self, mut k: Key) -> Option<Key> {
        while k != NO_KEY {
            let n = &self.nodes[k as usize];
            if n.layout.is_some() {
                return Some(k);
            }
            k = n.parent;
        }
        None
    }

    /// What overlay `key` is placed against: a hint without an anchor
    /// against the view it follows ([`Self::hint_anchor`]); one on a link
    /// of a text where the pointer came over the link (its text block
    /// for the keyboard focus, which comes with no pointer).
    fn resolved_anchor(&self, key: Key) -> OverlayAnchor {
        let Some(state) = self.overlay(key) else {
            return OverlayAnchor::None;
        };
        match state.config.anchor {
            OverlayAnchor::None if state.config.hint.is_some() => {
                let Some(k) = self.hint_anchor(key) else {
                    return OverlayAnchor::None;
                };
                if self.is_text_span(k) {
                    if let Some(at) = state.pointer.filter(|_| !state.focus_shown) {
                        return OverlayAnchor::Point(at);
                    }
                    return self.framed(k).map_or(OverlayAnchor::None, |f| {
                        OverlayAnchor::Node(self.nodes[f as usize].id)
                    });
                }
                OverlayAnchor::Node(self.nodes[k as usize].id)
            }
            anchor => anchor,
        }
    }

    /// Collects hint overlays whose `hint_anchor` is `anchor`, in O(1) without
    /// scanning unrelated dormant overlays.
    fn hints_for_anchor(&self, anchor: Key, require_in_view: bool, out: &mut Vec<Key>) {
        // 1. Implicit hints (`OverlayAnchor::None`): live under `anchor` without
        // an intervening framed node or text span.
        let anchor_node = &self.nodes[anchor as usize];
        let own = u32::from(anchor_node.is_overlay());
        let anchor_id = anchor_node.id;
        let walk_hints = anchor_node.subtree_overlays > own;
        let child_count = anchor_node.children.len();
        if walk_hints {
            // Released child keys stay listed until the detach flush.
            let mut stack = Vec::new();
            for i in 0..child_count {
                let c = self.nodes[anchor as usize].children[i];
                if self.own_child(anchor, c) && self.nodes[c as usize].subtree_overlays > 0 {
                    stack.push(c);
                }
            }
            while let Some(k) = stack.pop() {
                let (is_overlay, walk, count) = {
                    let Some(n) = self.nodes.get(k as usize) else {
                        continue;
                    };
                    let walk = n.layout.is_none();
                    (n.is_overlay(), walk, n.children.len())
                };
                if is_overlay {
                    if self.overlay(k).is_some_and(|s| {
                        s.config.hint.is_some() && matches!(s.config.anchor, OverlayAnchor::None)
                    }) && (!require_in_view || self.overlay_is_in_view(k))
                        && self.hint_anchor(k) == Some(anchor)
                        && !out.contains(&k)
                    {
                        out.push(k);
                    }
                } else if walk && !self.is_text_span(k) {
                    for i in 0..count {
                        let c = self.nodes[k as usize].children[i];
                        if self.own_child(k, c) && self.nodes[c as usize].subtree_overlays > 0 {
                            stack.push(c);
                        }
                    }
                }
            }
        }
        // 2. Explicit hints naming `anchor.id` directly or through an alias.
        if !self.overlay_state.explicit_anchors.is_empty() {
            if let Some(list) = self.overlay_state.explicit_anchors.get(&anchor_id) {
                for &k in list {
                    if self.overlay(k).is_some_and(|s| s.config.hint.is_some())
                        && (!require_in_view || self.overlay_is_in_view(k))
                        && self.hint_anchor(k) == Some(anchor)
                        && !out.contains(&k)
                    {
                        out.push(k);
                    }
                }
            }
            for &k in &self.overlay_state.explicit_anchor_aliases {
                if self.overlay(k).is_some_and(|s| s.config.hint.is_some())
                    && (!require_in_view || self.overlay_is_in_view(k))
                    && self.hint_anchor(k) == Some(anchor)
                    && !out.contains(&k)
                {
                    out.push(k);
                }
            }
        }
    }

    /// The pointer came over node `id`, moved on it or left it (`kind`), at
    /// `at` in its root view: the hints it anchors wait for it to rest, or
    /// hide. A hint on a link of a text follows the pointer while it waits,
    /// so it shows below where the pointer rests, as the systems' tooltips
    /// do, not where it happened to come over the link's line.
    pub(super) fn overlay_hover(&mut self, id: NodeId, kind: EventKind, at: Option<Point<Points>>) {
        let Ok(anchor) = self.key(id) else {
            return;
        };
        if kind == EventKind::MouseEnter {
            self.show_cut_text(anchor);
        }
        if self.nodes[anchor as usize].overlay_watched & watch::HINT == 0 && !self.has_cut_text(id)
        {
            return;
        }
        if kind == EventKind::MouseMove {
            if at.is_none() || !self.is_link_span(anchor) {
                return;
            }
            let hints: Vec<Key> = self
                .overlay_state
                .active_hints
                .iter()
                .copied()
                .filter(|&k| {
                    self.overlay(k)
                        .is_some_and(|s| s.waiting.is_some() && !s.hint_shown())
                        && self.hint_anchor(k) == Some(anchor)
                })
                .collect();
            for key in hints {
                if let Some(state) = self.overlay_mut(key) {
                    state.pointer = at;
                }
            }
            return;
        }
        let mut hints = Vec::new();
        self.hints_for_anchor(anchor, true, &mut hints);
        let span = self.is_link_span(anchor);
        match kind {
            EventKind::MouseEnter => {
                // Keys are reused: an anchor no longer showing hints is no longer one.
                let still: Vec<Key> = self
                    .overlay_state
                    .hovered_anchors
                    .iter()
                    .copied()
                    .filter(|&a| !self.hints_of(a).is_empty())
                    .collect();
                self.overlay_state.hovered_anchors = still;
                if !self.overlay_state.hovered_anchors.contains(&anchor) {
                    self.overlay_state.hovered_anchors.push(anchor);
                }
                // Only the innermost: the hints of the anchors around this one give way.
                let around: Vec<Key> = self
                    .overlay_state
                    .hovered_anchors
                    .iter()
                    .copied()
                    .filter(|&a| a != anchor && self.is_ancestor(a, anchor))
                    .collect();
                for a in around {
                    for key in self.hints_of(a) {
                        self.unhint_moving_on(key);
                    }
                }
                // A child of this anchor with its own hint is already under the pointer: it keeps the word.
                let inner = self.overlay_state.hovered_anchors.iter().any(|&a| {
                    a != anchor && self.is_ancestor(anchor, a) && !self.hints_of(a).is_empty()
                });
                if !inner {
                    for key in hints {
                        if span && let Some(state) = self.overlay_mut(key) {
                            // Where it goes, unless it shows already.
                            if !state.hint_shown() {
                                state.pointer = at;
                            }
                        }
                        self.hint_wait(key)
                    }
                }
            }
            _ => {
                // Drop `anchor` and any stale keys before walking ancestry.
                let still: Vec<Key> = self
                    .overlay_state
                    .hovered_anchors
                    .iter()
                    .copied()
                    .filter(|&a| a != anchor && !self.hints_of(a).is_empty())
                    .collect();
                self.overlay_state.hovered_anchors = still;
                for key in hints {
                    self.unhint_moving_on(key);
                }
                // Back on the innermost remaining hovered ancestor around it
                // (with no other hovered descendant anchor of its own): its
                // hint waits again.
                let back = self
                    .overlay_state
                    .hovered_anchors
                    .iter()
                    .copied()
                    .find(|&a| {
                        self.is_ancestor(a, anchor)
                            && !self
                                .overlay_state
                                .hovered_anchors
                                .iter()
                                .any(|&d| d != a && self.is_ancestor(a, d))
                    });
                if let Some(a) = back {
                    for key in self.hints_of(a) {
                        self.hint_wait(key);
                    }
                }
                self.hide_cut_text(id);
            }
        }
    }

    /// The anchors the hints no longer listen on (their hints went out of
    /// the view, a view around them hid, or they went) are no longer
    /// hovered: the platform tells nothing more of them, not even that the
    /// pointer left. As when it leaves one, the innermost hovered anchors
    /// left, which the pointer is still on, wait to show their hints again.
    fn sync_hovered_anchors(&mut self) {
        if self.overlay_state.hovered_anchors.is_empty() {
            return;
        }
        let hovered = std::mem::take(&mut self.overlay_state.hovered_anchors);
        let count = hovered.len();
        let still: Vec<Key> = hovered
            .into_iter()
            .filter(|&a| {
                let listens = self
                    .overlay_state
                    .hinting
                    .binary_search_by(|&(k, _)| k.cmp(&a))
                    .is_ok();
                listens && !self.hints_of(a).is_empty()
            })
            .collect();
        self.overlay_state.hovered_anchors = still;
        if self.overlay_state.hovered_anchors.len() == count {
            return;
        }
        let back: Vec<Key> = self
            .overlay_state
            .hovered_anchors
            .iter()
            .copied()
            .filter(|&a| {
                !self
                    .overlay_state
                    .hovered_anchors
                    .iter()
                    .any(|&d| d != a && self.is_ancestor(a, d))
            })
            .collect();
        for a in back {
            for key in self.hints_of(a) {
                self.hint_wait(key);
            }
        }
        // One shown at once (within the grace period) is placed in this pass.
        self.sync_queued_overlays();
    }

    /// The pointer moved on from hint `key`'s anchor (it left it, or came
    /// to an anchor inside it): the hint hides, and when it showed, the
    /// next anchor the pointer comes to within its grace period shows its
    /// hint at once.
    fn unhint_moving_on(&mut self, key: Key) {
        if self
            .overlay(key)
            .is_some_and(|s| s.hinted && s.host.is_some())
        {
            self.overlay_state.grace_from = Some(crate::time::now());
        }
        self.unhint(key);
    }

    /// The hint overlays shown against anchor `anchor`.
    pub(super) fn hints_of(&self, anchor: Key) -> Vec<Key> {
        let mut out = Vec::new();
        if self
            .nodes
            .get(anchor as usize)
            .and_then(|n| self.key(n.id).ok())
            == Some(anchor)
        {
            self.hints_for_anchor(anchor, false, &mut out);
        }
        out
    }

    /// The pointer is on hint `key`'s anchor: it shows once the pointer
    /// rested there for its delay ([`Self::hint_due`]), or at once within
    /// its grace period ([`Self::hint_skips_delay`]).
    fn hint_wait(&mut self, key: Key) {
        let executor = self.components.executor.clone();
        let id = self.nodes[key as usize].id;
        let skips = self.hint_skips_delay(key);
        let in_view = self.overlay_is_in_view(key);
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        if !in_view || state.hinted || state.waiting.is_some() {
            return;
        }
        if skips {
            self.hint_for_pointer(key, HintReason::Instant);
            return;
        }
        let delay = state.config.hint.unwrap_or(HINT_DELAY);
        state.waiting = Some(HintTimer(act_after(&executor, id, delay, Action::Hint(id))));
        self.sync_active_hint(key);
    }

    /// Whether hint `key` shows at once as the pointer comes to its anchor,
    /// without waiting its delay: the pointer left an anchor whose hint it
    /// showed less than the grace period ago ([`HINT_GRACE_PERIOD`]), or a hint it showed is still
    /// in the view (an anchor inside another). Hints the focus or the app
    /// showed count for nothing: the pointer has not paid its rest. A hint
    /// whose delay never ends ([`HINT_ENDLESS`]) waits it still.
    fn hint_skips_delay(&self, key: Key) -> bool {
        let Some(state) = self.overlay(key) else {
            return false;
        };
        if state.config.hint.is_some_and(|d| d >= HINT_ENDLESS) {
            return false;
        }
        let grace = HINT_GRACE_PERIOD;
        let recent = self
            .overlay_state
            .grace_from
            .is_some_and(|from| crate::time::now().saturating_duration_since(from) < grace);
        recent
            || self.overlay_state.shown_overlays.iter().any(|&k| {
                k != key
                    && self
                        .overlay(k)
                        .is_some_and(|s| s.config.hint.is_some() && s.hinted && s.host.is_some())
            })
    }

    /// Hint overlay `id`'s delay is over with the pointer on its anchor: it
    /// shows (in the commit).
    pub(super) fn hint_due(&mut self, id: NodeId) {
        let Ok(key) = self.key(id) else {
            return;
        };
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        if state.waiting.take().is_none() || state.config.hint.is_none() {
            self.sync_active_hint(key);
            return;
        }
        self.sync_active_hint(key);
        self.hint_for_pointer(key, HintReason::Pointer);
    }

    /// The pointer shows hint `key` (in the commit), after its delay
    /// ([`HintReason::Pointer`]) or at once ([`HintReason::Instant`]): it
    /// asks to show unless the focus showed it already.
    fn hint_for_pointer(&mut self, key: Key, reason: HintReason) {
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        let was = state.hint_shown();
        state.hinted = true;
        self.sync_active_hint(key);
        if !was {
            self.hint_changed(key, true, reason);
        }
    }

    /// Hint `key` stops waiting, and hides when the pointer had it shown
    /// (and the focus does not keep it).
    fn unhint(&mut self, key: Key) {
        self.hide_hint(key, false, HintReason::Pointer);
    }

    /// A press went down or a context menu was asked for: every hint the
    /// pointer shows or waits for hides, as the systems' tooltips do on a
    /// click. It shows again only once the pointer comes to an anchor anew.
    /// A hint the keyboard focus shows stays.
    pub(super) fn overlay_pressed(&mut self) {
        if self.overlay_state.active_hints.is_empty() {
            return;
        }
        let hints: Vec<Key> = self
            .overlay_state
            .active_hints
            .iter()
            .copied()
            .filter(|&k| {
                self.overlay(k)
                    .is_some_and(|s| s.config.hint.is_some() && (s.hinted || s.waiting.is_some()))
            })
            .collect();
        if hints.is_empty() {
            return;
        }
        self.overlay_state.grace_from = None;
        for key in hints {
            self.unhint(key);
        }
    }

    /// Scroll view or list `scroll` moved its content: a hint on a link of
    /// a text in it, placed where the pointer came over the link (a point
    /// of the root view, which does not move with the link), would show
    /// where the link was. It hides, as when the pointer leaves the link;
    /// the pointer coming over a link again shows that link's where it is.
    /// A hint the keyboard focus shows stays, placed against the link's
    /// text block, which the scroll moves.
    pub(super) fn overlay_scrolled(&mut self, scroll: Key) {
        if self.overlay_state.active_hints.is_empty() {
            return;
        }
        let hints: Vec<Key> = self
            .overlay_state
            .active_hints
            .iter()
            .copied()
            .filter(|&k| {
                self.overlay(k).is_some_and(|s| {
                    s.in_view
                        && s.config.hint.is_some()
                        && matches!(s.config.anchor, OverlayAnchor::None)
                        && s.pointer.is_some()
                        && (s.hinted || s.waiting.is_some())
                }) && self
                    .hint_anchor(k)
                    .is_some_and(|a| self.is_text_span(a) && self.is_within(a, scroll))
            })
            .collect();
        for key in hints {
            if let Some(state) = self.overlay_mut(key) {
                state.pointer = None;
            }
            self.unhint(key);
        }
    }

    /// Whether `key` is `outer` or inside it.
    pub(super) fn is_within(&self, mut key: Key, outer: Key) -> bool {
        while key != NO_KEY {
            if key == outer {
                return true;
            }
            key = self.nodes[key as usize].parent;
        }
        false
    }

    /// Hint `key` stops waiting and the pointer's showing ends, the
    /// focus's too when `focus`: it asks to hide when it was shown.
    fn hide_hint(&mut self, key: Key, focus: bool, reason: HintReason) {
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        state.waiting = None;
        let was = state.hint_shown();
        state.hinted = false;
        if focus {
            state.focus_shown = false;
        }
        let now = state.hint_shown();
        self.sync_active_hint(key);
        if was && !now {
            self.hint_changed(key, false, reason);
        }
    }

    /// The focus moved: the hints whose anchor it came to show when the
    /// keyboard brought it there (`Core::focus_by_keyboard`), those it left
    /// hide; a move inside an anchor decides nothing again. The focus
    /// counts for the nearest hint's anchor on its chain, up to the overlay
    /// it is in (a popup's focus is not on its trigger's hint).
    pub(super) fn focus_hints(&mut self) {
        let mut target = None;
        let mut target_hints = Vec::new();
        for &(k, _) in &self.focus_chain {
            target_hints.clear();
            self.hints_for_anchor(k, true, &mut target_hints);
            if !target_hints.is_empty() {
                target = Some(k);
                break;
            }
            if self.nodes[k as usize].is_overlay() {
                break;
            }
        }
        let mut hints = target_hints;
        for &k in &self.overlay_state.active_hints {
            if self
                .overlay(k)
                .is_some_and(|s| s.config.hint.is_some() && s.focus_on)
                && !hints.contains(&k)
            {
                hints.push(k);
            }
        }
        if hints.is_empty() {
            return;
        }
        let keyboard = self.focus_by_keyboard;
        for key in hints {
            let on =
                self.overlay_is_in_view(key) && target.is_some() && self.hint_anchor(key) == target;
            let Some(state) = self.overlay_mut(key) else {
                continue;
            };
            if on == state.focus_on {
                continue;
            }
            state.focus_on = on;
            let was = state.hint_shown();
            // A press that brings the focus hid the pointer's hint: showing
            // it for that focus would keep it up long after the pointer
            // left (a toolbar's tooltip after every click). Only the
            // keyboard's focus shows it, as `focus-visible:` shows a ring.
            state.focus_shown = on && keyboard;
            let now = state.hint_shown();
            self.sync_active_hint(key);
            if was != now {
                self.hint_changed(key, now, HintReason::Focus);
            }
        }
    }

    /// Tells hint `key` what the pointer or the focus asks for: `Show` or
    /// `Dismiss`, with why.
    fn hint_changed(&mut self, key: Key, shown: bool, reason: HintReason) {
        self.overlay_state.queued.push(key);
        let node = &self.nodes[key as usize];
        let kind = if shown {
            EventKind::Show
        } else {
            EventKind::Dismiss
        };
        if node.events.contains(kind) {
            self.events.push(crate::element::JsEvent::Event(
                node.id,
                kind,
                EventPayload::Map(vec![(
                    "reason",
                    PayloadValue::Str(reason.as_str().to_owned()),
                )]),
            ));
        }
    }

    /// A finger or button went down: the hints whose anchors it is on hide
    /// (and wait for the pointer to come again).
    fn hint_touches(&mut self, touch: &TouchEvent) {
        if self.overlay_state.active_hints.is_empty() {
            return;
        }
        let hints: Vec<Key> = self
            .overlay_state
            .active_hints
            .iter()
            .copied()
            .filter(|&k| {
                self.overlay(k).is_some_and(|s| {
                    s.config.hint.is_some() && (s.hint_shown() || s.waiting.is_some())
                })
            })
            .collect();
        for key in hints {
            // A link's text block for a link of a text: a touch's path
            // holds views.
            let Some(anchor) = self
                .hint_anchor(key)
                .and_then(|k| self.framed(k))
                .map(|k| self.nodes[k as usize].id)
            else {
                continue;
            };
            let pressed = touch
                .points
                .iter()
                .any(|p| p.changed && p.path.contains(&anchor));
            if pressed {
                // Acting on the anchor, not reading hints: the next anchor
                // waits its delay, as `gpui-component`'s press hides its
                // tooltip with no grace period.
                self.overlay_state.grace_from = None;
                self.hide_hint(key, true, HintReason::Pointer);
            }
        }
    }

    /// Sets the `tooltip` of node `key`: a hint overlay the core makes
    /// inside it, showing the element JS made.
    pub(super) fn set_tooltip(&mut self, key: Key, content: TooltipContent) {
        self.set_tooltip_name(key, content != TooltipContent::None);
        let id = self.nodes[key as usize].id;
        let mut made = self.overlay_state.tooltips.get(&id).copied();
        // The element was the hint overlay itself: anything else starts
        // again from a hint overlay of the core's.
        if let Some(adopted) = made.filter(|m| m.content == Some(m.overlay)) {
            if content == TooltipContent::Node(adopted.overlay) {
                return;
            }
            self.overlay_state.tooltips.remove(&id);
            self.release_tooltip(adopted);
            made = None;
        }
        let made = match (content, made) {
            (TooltipContent::None, made) => {
                if let Some(made) = made {
                    self.overlay_state.tooltips.remove(&id);
                    self.release_tooltip(made);
                }
                return;
            }
            (TooltipContent::Node(node), made) => {
                let mut made = match made {
                    Some(made) => made,
                    None => match self.make_tooltip(id) {
                        Some(made) => made,
                        None => return,
                    },
                };
                if made.content == Some(node) {
                    return;
                }
                if let Some(old) = made.content.take() {
                    self.detach_tooltip_content(old);
                }
                match self.insert(made.overlay, node, None) {
                    Ok(()) => {
                        made.content = Some(node);
                        if node != made.overlay {
                            self.overlay_state.unadopted_tooltips.push(id);
                        }
                    }
                    Err(e) => log::error!(target: "js", "a tooltip's element is not shown: {e:?}"),
                }
                made
            }
        };
        self.overlay_state.tooltips.insert(id, made);
    }

    /// The element element `id` shows as its `tooltip` (the hint overlay
    /// itself for `nsh-base`'s `Tooltip`), while it has one: its `tooltip`
    /// prop's, or else a hint overlay among its children (Rust's
    /// `.tooltip(..)`).
    pub(super) fn tooltip_content(&self, id: NodeId) -> Option<Key> {
        if let Some(tooltip) = self.overlay_state.tooltips.get(&id) {
            return self.key(tooltip.content?).ok();
        }
        let key = self.key(id).ok()?;
        let count = self.nodes[key as usize].children.len();
        (0..count).find_map(|i| {
            let c = self.nodes[key as usize].children[i];
            // A released key left by a deferred detach is not a tooltip.
            if !self.own_child(key, c) {
                return None;
            }
            let overlay = self.nodes[c as usize].is_overlay()
                && self.overlay(c).is_some_and(|s| {
                    // An anchored hint is another element's.
                    s.config.hint.is_some() && matches!(s.config.anchor, OverlayAnchor::None)
                });
            overlay.then_some(c)
        })
    }

    /// A hint overlay inside element `id`, above it, for its `tooltip`.
    fn make_tooltip(&mut self, id: NodeId) -> Option<CoreTooltip> {
        let overlay = self.components.alloc();
        let gap = px(TOOLTIP_GAP);
        let ops = [
            Op::Create {
                id: overlay,
                tag: Tag::Overlay,
            },
            // Never in the way of the pointer: the element works as without.
            Op::SetProp {
                id: overlay,
                prop: Prop::PointerEvents(PointerEvents::None),
            },
            Op::SetProp {
                id: overlay,
                prop: Prop::Overlay(OverlayProp::Hint(Some(HINT_DELAY))),
            },
            Op::SetProp {
                id: overlay,
                prop: Prop::Overlay(OverlayProp::Placement(Placement::Top)),
            },
            Op::SetProp {
                id: overlay,
                prop: Prop::Overlay(OverlayProp::Offset(gap)),
            },
            Op::SetProp {
                id: overlay,
                prop: Prop::Overlay(OverlayProp::Margin(gap)),
            },
        ];
        for op in ops {
            if let Err(e) = self.apply_op(op) {
                log::error!(target: "js", "a tooltip is not made: {e:?}");
                return None;
            }
        }
        // Into the element itself, wherever a component places its
        // children.
        if let Err(e) = self.insert(id, overlay, None) {
            log::error!(target: "js", "a tooltip is not made: {e:?}");
            let _ = self.release(overlay);
            return None;
        }
        Some(CoreTooltip {
            overlay,
            content: None,
        })
    }

    /// The elements of `tooltip`s that are hint overlays themselves (a
    /// `Tooltip` of `nsh-base`, whose root its view made one) take the place
    /// of the core's: in the element, with their own placement, delay and
    /// look (after the components rendered, before the overlays are shown).
    fn adopt_hint_tooltips(&mut self) {
        let pending = std::mem::take(&mut self.overlay_state.unadopted_tooltips);
        for id in pending {
            let Some(&made) = self.overlay_state.tooltips.get(&id) else {
                continue;
            };
            let Some(content) = made.content else {
                continue;
            };
            if content == made.overlay {
                continue;
            }
            let adoptable = self.key(content).is_ok_and(|k| {
                self.nodes[k as usize].is_overlay()
                    && self.overlay(k).is_some_and(|s| s.config.hint.is_some())
            });
            if !adoptable {
                continue;
            }
            if let Err(e) = self.insert(id, content, None) {
                log::error!(target: "js", "a tooltip's element is not shown: {e:?}");
                continue;
            }
            let _ = self.release(made.overlay);
            let mut made = made;
            made.overlay = content;
            self.overlay_state.tooltips.insert(id, made);
        }
    }

    /// The element shown as a tooltip leaves it (it stays JS's).
    fn detach_tooltip_content(&mut self, content: NodeId) {
        if let Ok(k) = self.key(content)
            && self.nodes[k as usize].parent != NO_KEY
        {
            self.detach(k);
        }
    }

    /// Releases the nodes made for a `tooltip`.
    fn release_tooltip(&mut self, made: CoreTooltip) {
        if let Some(content) = made.content {
            self.detach_tooltip_content(content);
            if content == made.overlay {
                // The element's own (a `Tooltip`'s): JS's to release.
                return;
            }
        }
        let _ = self.release(made.overlay);
    }

    /// The window whose Escape binding `binding` is ([`escape_binding`]):
    /// the main window or one of the app's own open now. A window closed
    /// since the key was matched is none: the id is no binding any more.
    pub(super) fn escape_window(&self, binding: u32) -> Option<NodeId> {
        let window = (ESCAPE_BINDING - binding).checked_add(crate::ROOT_ID)?;
        (window == crate::ROOT_ID || self.window_ids.values().any(|(root, _)| *root == window))
            .then_some(window)
    }

    /// Escape's bindings, one in each window showing an overlay that
    /// listens to `onCancel`: it fires only for a key pressed there, as a
    /// view's binding of its window does. Hints bind no key, as the
    /// desktops' tooltips take none: Escape does with one shown what it
    /// does without it.
    pub(super) fn overlay_key_bindings(&self) -> Vec<KeyBinding> {
        let Ok(escape) = Keystroke::parse_with("escape", false) else {
            return Vec::new();
        };
        // A drag and drop going on is cancelled by Escape in its window
        // (`drag.rs`), as a popup there is.
        let dragging = self
            .drag
            .escape_window()
            .filter(|w| !self.overlay_state.cancel.contains(w));
        self.overlay_state
            .cancel
            .iter()
            .copied()
            .chain(dragging)
            .filter_map(|window| {
                // The focused content takes Escape itself: no binding above
                // it in its window.
                if self.overlay_state.escape_to_focus == Some(window) {
                    return None;
                }
                let binding = KeyBinding::new(escape_binding(window), escape, When::Always, false);
                // Without windows of the app's own there is one window,
                // whatever the platform names it.
                Some(if self.window_ids.is_empty() {
                    binding
                } else {
                    binding.in_window(window)
                })
            })
            .collect()
    }

    /// The window (root node) whose top shown overlay listening to
    /// `onCancel` the keyboard focus is inside, when it, or an enabled
    /// ancestor within that overlay, captures Escape (`captureKeys`): the
    /// content, like an editor in a popover, handles Escape first, as a
    /// focused element does on the Web before the page's own handlers.
    /// Back and the screen reader's escape gesture still cancel the
    /// overlay.
    pub(super) fn focus_takes_escape(&self) -> Option<NodeId> {
        if self.overlay_state.cancel.is_empty() {
            return None;
        }
        let (focus, focus_id) = self.focus?;
        if self
            .nodes
            .get(focus as usize)
            .is_none_or(|n| n.id != focus_id)
        {
            return None;
        }
        let window = self.key_window(focus);
        let top = self.top_cancel_overlay(window, false)?;
        let escape = Keystroke::parse_with("escape", false).ok()?;
        // A native text input keeps its own keys and captures none.
        if self.nodes[focus as usize].kind == Kind::Input {
            return None;
        }
        let mut key = focus;
        let mut captured = false;
        loop {
            if key == top {
                return captured.then_some(window);
            }
            let node = &self.nodes[key as usize];
            if !captured
                && node.props.as_ref().is_some_and(|p| {
                    !p.accessibility.state.disabled && p.key_capture.captures_key(Some(&escape))
                })
            {
                captured = true;
            }
            if node.parent == NO_KEY {
                return None;
            }
            key = node.parent;
        }
    }

    /// The top shown overlay of window `window` (its root node) listening
    /// to `onCancel`, not on its way out (`OverlayProp::Closing`), that no
    /// dialog is shown above ([`Self::under_dialog`]); for `back`, not one
    /// that hears only Escape (`OverlayProp::EscapeOnly`). The windows
    /// share one stack of shown overlays: those of the others are skipped.
    fn top_cancel_overlay(&self, window: NodeId, back: bool) -> Option<Key> {
        if self.overlay_state.shown_overlays.is_empty() {
            return None;
        }
        let dialogs = self.shown_dialogs();
        self.overlay_state
            .shown_overlays
            .iter()
            .rev()
            .copied()
            .find(|&k| {
                self.nodes[k as usize].events.contains(EventKind::Cancel)
                    && self.window_of(k) == window
                    && self.overlay(k).is_some_and(|s| {
                        !s.closing
                            && !(back && s.escape_only)
                            && s.host
                                .is_some_and(|host| !self.under_dialog(&dialogs, host))
                    })
            })
    }

    /// The dialogs shown: made, displayed modals that are not windows of
    /// the app's own.
    fn shown_dialogs(&self) -> Vec<Key> {
        self.roots
            .iter()
            .copied()
            .filter(|&k| {
                let node = &self.nodes[k as usize];
                node.kind == Kind::Modal
                    && node.created
                    && !self.window_ids.values().any(|(root, _)| *root == node.id)
                    && self.displayed_in_tree(k)
            })
            .collect()
    }

    /// Whether one of `dialogs` is shown above root view `host`: opened
    /// inside it, so it takes Escape and back itself (`onRequestClose`)
    /// before the overlays `host` shows, as a modal `<dialog>` does on the
    /// Web above an open popover. A modal around `host` (the window it is
    /// in) is under it, not above.
    fn under_dialog(&self, dialogs: &[Key], host: NodeId) -> bool {
        let Ok(host) = self.key(host) else {
            return false;
        };
        dialogs
            .iter()
            .any(|&dialog| dialog != host && self.is_ancestor(host, dialog))
    }

    /// Escape pressed in window `window` (its root node), or the back
    /// button when `back` (the main window's, [`crate::ROOT_ID`]):
    /// `onCancel` of that window's top overlay listening to it; whether
    /// one took it.
    pub(super) fn overlay_cancel(&mut self, window: NodeId, back: bool) -> bool {
        let Some(key) = self.top_cancel_overlay(window, back) else {
            return false;
        };
        let id = self.nodes[key as usize].id;
        self.events.push(crate::element::JsEvent::Event(
            id,
            EventKind::Cancel,
            EventPayload::None,
        ));
        true
    }

    /// A touch on the surface: `onPressOutside` of the shown overlays
    /// watching presses that a finger went down outside of.
    pub(super) fn overlay_touches(&mut self, touch: &TouchEvent) {
        if touch.phase != TouchPhase::Start {
            return;
        }
        if !self.overlay_state.hinting.is_empty() {
            self.hint_touches(touch);
        }
        if self.overlay_state.watched.is_empty() {
            return;
        }
        for point in touch.points.iter().filter(|p| p.changed) {
            self.press_outside(point.page, &point.path);
        }
    }

    /// A context menu asked for on `id`: a secondary click goes down as a
    /// press does, so the shown overlays it is outside of hear
    /// `onPressOutside` (a menu open elsewhere closes as a new one opens).
    /// The platforms send no touch for a secondary click; a menu asked for
    /// by the keyboard or an assistive technology is no press, nor is a
    /// long press, whose touch went down already.
    ///
    /// Returns those `onPressOutside` events (each overlay and its payload)
    /// for the caller to hand out in place of `onContextMenu`: a click
    /// that closes an open menu opens no other one, as with the platforms'
    /// own menus.
    pub fn context_menu_presses_outside(
        &mut self,
        id: NodeId,
        event: &ContextMenuEvent,
    ) -> Vec<(NodeId, EventPayload)> {
        if event.pointer_type != Some(PointerType::Mouse) || self.overlay_state.watched.is_empty() {
            return Vec::new();
        }
        self.presses_on(id, event.page_position)
    }

    /// A press outside shown overlay `id` closes it: it hears
    /// `onPressOutside`, is not on its way out (`OverlayProp::Closing`)
    /// and is no `Popover` or `Menu` a press outside leaves open
    /// (`OverlayProp::PassSecondaryPress`). A secondary click that only
    /// reached such overlays still opens its menu.
    #[doc(hidden)]
    pub fn closes_on_press_outside(&self, id: NodeId) -> bool {
        self.key(id).is_ok_and(|key| {
            self.nodes[key as usize]
                .events
                .contains(EventKind::PressOutside)
                && self
                    .overlay(key)
                    .is_some_and(|s| !s.pass_secondary_press && !s.closing)
        })
    }

    /// A press at `page` that went to view `id`'s hosted native content
    /// (a web view's page takes its presses, and the platform does not
    /// pick them through the core): the shown overlays watching presses
    /// that `id` is outside of hear `onPressOutside`, as for a press on
    /// any other view.
    ///
    /// Returns those events for the caller to hand out, as
    /// [`Core::context_menu_presses_outside`].
    pub fn presses_on_native(
        &mut self,
        id: NodeId,
        page: Point<Points>,
    ) -> Vec<(NodeId, EventPayload)> {
        if self.overlay_state.watched.is_empty() {
            return Vec::new();
        }
        self.presses_on(id, page)
    }

    /// The `onPressOutside` events of a press at `page` on `id` and its
    /// ancestors.
    fn presses_on(&mut self, id: NodeId, page: Point<Points>) -> Vec<(NodeId, EventPayload)> {
        let Ok(mut key) = self.key(id) else {
            return Vec::new();
        };
        let mut path = Vec::new();
        while key != NO_KEY {
            path.push(self.nodes[key as usize].id);
            key = self.nodes[key as usize].parent;
        }
        self.presses_outside(page, &path, None)
    }

    /// A press beyond the root view, at `page` in its coordinates: on what
    /// is around the surface, where the platform draws the root view's
    /// anchored overlays too (the web page around the player's container,
    /// `overlays: "viewport"`). It misses every view, so each shown
    /// overlay watching presses hears `onPressOutside`, as a press in the
    /// root view outside it.
    ///
    /// Returns those events (each overlay and its payload) for the caller
    /// to hand out, as [`Core::context_menu_presses_outside`].
    pub fn presses_beyond_root(&mut self, page: Point<Points>) -> Vec<(NodeId, EventPayload)> {
        if self.overlay_state.watched.is_empty() {
            return Vec::new();
        }
        self.presses_outside(page, &[], None)
    }

    /// A press beyond root view `root`, at `page` in its coordinates, as
    /// [`Core::presses_beyond_root`] but only for the overlays shown in
    /// that root view: a press on a desktop window's frame, around which
    /// the platform shows that window's anchored overlays, is outside them
    /// and inside the app's other windows, whose overlays stay.
    #[doc(hidden)]
    pub fn presses_beyond_root_of(
        &mut self,
        root: NodeId,
        page: Point<Points>,
    ) -> Vec<(NodeId, EventPayload)> {
        if self.overlay_state.watched.is_empty() {
            return Vec::new();
        }
        self.presses_outside(page, &[], Some(root))
    }

    /// The `onPressOutside` events of a press at `page` on the views of
    /// `path`, taken from the queue for the caller to hand out; with `root`,
    /// only those of the overlays shown in that root view.
    fn presses_outside(
        &mut self,
        page: Point<Points>,
        path: &[NodeId],
        root: Option<NodeId>,
    ) -> Vec<(NodeId, EventPayload)> {
        let from = self.events.len();
        self.press_outside_in(page, path, root);
        self.events
            .drain(from..)
            .filter_map(|event| match event {
                crate::element::JsEvent::Event(id, _, payload) => Some((id, payload)),
                _ => None,
            })
            .collect()
    }

    /// A press at `page` on the views of `path` (the one pressed first):
    /// `onPressOutside` of the shown overlays watching presses that it is
    /// outside of, their anchors and the overlays inside them.
    fn press_outside(&mut self, page: Point<Points>, path: &[NodeId]) {
        self.press_outside_in(page, path, None);
    }

    /// [`Self::press_outside`], with `root` only for the overlays shown in
    /// that root view.
    fn press_outside_in(&mut self, page: Point<Points>, path: &[NodeId], root: Option<NodeId>) {
        for i in 0..self.overlay_state.shown_overlays.len() {
            let key = self.overlay_state.shown_overlays[i];
            let node = &self.nodes[key as usize];
            let Some(state) = self.overlay(key) else {
                continue;
            };
            if state.host.is_none()
                || state.closing
                || !node.events.contains(EventKind::PressOutside)
            {
                continue;
            }
            if root.is_some_and(|root| state.host != Some(root)) {
                continue;
            }
            let id = node.id;
            let anchor = outside_node(state);
            let inside = path.iter().any(|&p| {
                p == id
                    || Some(p) == anchor
                    || self.key(p).is_ok_and(|k| {
                        self.nodes[k as usize].is_overlay() && self.is_ancestor(key, k)
                    })
            });
            if inside {
                continue;
            }
            self.events.push(crate::element::JsEvent::Event(
                id,
                EventKind::PressOutside,
                EventPayload::Map(vec![("pagePosition", PayloadValue::Point(page))]),
            ));
        }
    }

    /// The size of the root view overlay `key` is shown in.
    fn overlay_host_size(&self, host: NodeId) -> Option<(Size<Points>, crate::EdgeInsets)> {
        if host == ROOT_ID {
            return Some((self.viewport, self.safe_area));
        }
        let key = self.key(host).ok()?;
        let root = self.nodes[key as usize].root.as_ref()?;
        // A window whose size is not known yet: as large as its content.
        let size = self
            .root_view_size(key)
            .unwrap_or(self.nodes[key as usize].frame.size);
        Some((size, root.insets))
    }

    /// The room overlay `key` shown in `host` keeps to beside its anchor:
    /// the root view's safe area less the overlay's `margin`, or the area
    /// the platform shows the root view's overlays in
    /// ([`Core::set_overlay_area`]). In the surface's root view it also
    /// leaves out what the software keyboard covers of the view's bottom
    /// (the environment's keyboard height, which includes the bottom safe
    /// area under it), so a popover flips or shrinks above the keyboard
    /// rather than go under it, as a panel docked to the bottom is lifted
    /// above it. That height is measured over the surface's root view, so
    /// a modal's root view keeps to its own insets; the platform's area
    /// leaves the keyboard out already.
    fn overlay_area(&self, key: Key, host: NodeId) -> Option<Bounds<Points>> {
        let m = self.overlay_margin(key)?;
        // Shown beyond the root view (the web's `overlays: "viewport"`, a
        // desktop's popup windows): the platform's area, its safe area
        // already left out. One the platform places itself is placed as if
        // nothing were in the way.
        match self.overlay_room(host) {
            Some(OverlayRoom::Area(area)) => return Some(inset(area, [m, m, m, m])),
            Some(OverlayRoom::PlacedByPlatform(_)) => {
                let far = PLACED_BY_PLATFORM_REACH;
                return Some(rect(-far, -far, far * 2.0, far * 2.0));
            }
            None => {}
        }
        let (size, insets) = self.overlay_host_size(host)?;
        let bottom = match host {
            ROOT_ID => insets
                .bottom
                .max(self.components.environment.keyboard_height),
            _ => insets.bottom,
        };
        Some(inset(
            rect(0.0, 0.0, size.width.0, size.height.0),
            [
                insets.top.0 + m,
                insets.right.0 + m,
                bottom.0 + m,
                insets.left.0 + m,
            ],
        ))
    }

    /// Where the platform placed overlay `id` ([`Core::set_root_overlay_room`]):
    /// its `origin` in its root view's coordinates, the side of its anchor
    /// it went on (the other one when it flipped it to stay on screen) and
    /// the `size` it shows it at, for the anchor and size it was last
    /// given. Its frame moves there and `onPosition` reports it at the next
    /// commit. A `size` less than the overlay's (a compositor shrinks a
    /// popup that the screen has no room for) is its room beside that
    /// anchor: it is laid out in it, and `onPosition` tells it as
    /// `available`, so a list scrolls within what is on screen. Ignored
    /// for an overlay the platform does not place.
    #[doc(hidden)]
    pub fn set_overlay_placed(
        &mut self,
        id: NodeId,
        origin: Point<Points>,
        placement: Placement,
        size: Size<Points>,
    ) {
        let Ok(key) = self.key(id) else {
            return;
        };
        let Some(state) = self.overlay(key) else {
            return;
        };
        let (Some(host), Some(anchor), Some((_, bounds))) =
            (state.host, state.native_anchor, state.placed)
        else {
            return;
        };
        if !matches!(
            self.overlay_room(host),
            Some(OverlayRoom::PlacedByPlatform(_))
        ) {
            return;
        }
        let placed = Some(PlatformPlaced {
            anchor: anchor.bounds,
            size: bounds.size,
            origin,
            placement,
        });
        // Less room than its size on an axis: that axis's room, for as
        // long as the anchor holds (it never grows back there: the
        // platform shows a smaller overlay whole).
        let short = |shown: Points, laid: Points| shown.0 < laid.0 - 0.5;
        let room = match state.platform_room {
            Some((a, room)) if a == anchor.bounds => Some(room),
            _ => None,
        };
        let room = if short(size.width, bounds.size.width) || short(size.height, bounds.size.height)
        {
            let base = room.unwrap_or(Size {
                width: Points(f32::INFINITY),
                height: Points(f32::INFINITY),
            });
            Some(Size {
                width: match short(size.width, bounds.size.width) {
                    true => Points(base.width.0.min(size.width.0)),
                    false => base.width,
                },
                height: match short(size.height, bounds.size.height) {
                    true => Points(base.height.0.min(size.height.0)),
                    false => base.height,
                },
            })
        } else {
            room
        };
        let platform_room = room.map(|r| (anchor.bounds, r));
        let state = self.overlay_mut(key).expect("overlay");
        if state.platform_placed != placed || state.platform_room != platform_room {
            state.platform_placed = placed;
            state.platform_room = platform_room;
            self.needs_layout = true;
        }
    }

    /// The distance overlay `key` keeps from the edges of its room.
    fn overlay_margin(&self, key: Key) -> Option<f32> {
        let state = self.overlay(key)?;
        // In a terminal the Cell of the frame around the box keeps it off
        // the edge already: the app's margin would add a blank column.
        Some(if state.margin_set {
            state.config.margin.0
        } else if self.layout.grid().is_some() {
            0.0
        } else {
            self.snap_to_window_margin.0
        })
    }

    /// The room root view `host`'s platform shows its anchored overlays
    /// in beyond it, if it does.
    pub(super) fn overlay_room(&self, host: NodeId) -> Option<OverlayRoom> {
        self.overlay_bounds
            .iter()
            .find(|(root, _)| *root == host)
            .map(|&(_, room)| room)
    }

    /// The room anchored overlay `key` in root view `host` is laid out in
    /// and told of (`available`): its area's size, or the room the
    /// platform that places it gave, less its margin, and no more than it
    /// had beside `anchor` (the one it was last placed against when
    /// `None`).
    fn overlay_layout_room(
        &self,
        key: Key,
        host: NodeId,
        anchor: Option<Bounds<Points>>,
    ) -> Option<Size<Points>> {
        match self.overlay_room(host) {
            Some(OverlayRoom::PlacedByPlatform(room)) => {
                let m = self.overlay_margin(key)?;
                let room = inset(rect(0.0, 0.0, room.width.0, room.height.0), [m, m, m, m]).size;
                // Less beside the anchor the platform placed it against.
                let state = self.overlay(key)?;
                let anchor = anchor.or(state.native_anchor.map(|a| a.bounds));
                Some(match state.platform_room {
                    Some((at, less)) if Some(at) == anchor => Size {
                        width: Points(room.width.0.min(less.width.0)),
                        height: Points(room.height.0.min(less.height.0)),
                    },
                    _ => room,
                })
            }
            _ => self.overlay_area(key, host).map(|area| area.size),
        }
    }

    /// Lays out shown overlay `key` when the box it is laid out in or its
    /// content changed, and places it. One with an anchor is laid out in
    /// the room it is placed in ([`Self::overlay_area`]), so content wider
    /// than that room wraps within it; one without in a box the size of
    /// its root view, as a `position: fixed` box.
    pub(super) fn layout_overlay(&mut self, key: Key) {
        let Some(state) = self.overlay(key) else {
            return;
        };
        let (Some(host), wrapper) = (state.host, state.wrapper) else {
            return;
        };
        let anchored = self.resolved_anchor(key) != OverlayAnchor::None;
        let size = match anchored {
            false => self.overlay_host_size(host).map(|(size, _)| size),
            true => self.overlay_layout_room(key, host, None),
        };
        let Some(size) = size else {
            return;
        };
        let root = self.nodes[key as usize].root.as_ref().expect("root state");
        let changed = root.laid_out != Some((size, 0.0));
        if !changed && !self.layout.dirty(wrapper) {
            return;
        }
        // Also when only its content changed: the box may still be the
        // frame's room of the layout before (below).
        self.layout.set_style(wrapper, sized(size));
        self.nodes[key as usize]
            .root
            .as_mut()
            .expect("root state")
            .laid_out = Some((size, 0.0));
        // Its content may have changed: measured again when needed.
        if let Some(state) = self.overlay_mut(key) {
            state.natural = None;
        }
        self.layout_root(wrapper, definite(size));
        // A terminal frames a popup's box one Cell outside it, which is
        // placed with the box (`overlay_origin`): a box that fills the
        // room would put its frame past the margin. Whether there is such
        // a frame is the layout's (it keeps a card's border inside the box
        // instead), so it is known only now: such a box is laid out once
        // more, within the frame.
        if anchored && self.layout.grid().is_some() {
            let ring = self.outside_frame(key);
            let room = framed_room(size, ring);
            let laid = self.nodes[key as usize]
                .layout
                .map(|l| self.rounded_layout(l).size);
            if laid.is_some_and(|l| l.width > room.width.0 + 0.5 || l.height > room.height.0 + 0.5)
            {
                self.layout.set_style(wrapper, sized(room));
                self.layout_root(wrapper, definite(room));
            }
        }
        self.emit_frames(key);
    }

    /// Where overlay `key` of `frame` (as laid out in its root view) goes:
    /// against its anchor when it has one it can find. Reports a new
    /// placement to `onPosition`.
    pub(super) fn overlay_origin(&mut self, key: Key, frame: Bounds<Points>) -> Point<Points> {
        let Some(state) = self.overlay(key) else {
            return frame.origin;
        };
        let (config, Some(host)) = (state.config, state.host) else {
            return frame.origin;
        };
        let closing = state.closing;
        let locked_side = closing
            .then(|| state.placed.map(|(placed, _)| placed.placement))
            .flatten();
        let last_anchor = closing
            .then(|| state.native_anchor.map(|anchor| anchor.bounds))
            .flatten();
        let resolved_anchor = self.resolved_anchor(key);
        let anchor = match resolved_anchor {
            OverlayAnchor::None => None,
            // In a terminal the pointer is on a Cell, not a point: the
            // whole Cell is the anchor, so an overlay below it starts on
            // the next row instead of covering the row it points at.
            OverlayAnchor::Point(p) => Some(match self.layout.grid() {
                Some(grid) => rect(
                    (p.x.0 / grid.width).floor() * grid.width,
                    (p.y.0 / grid.height).floor() * grid.height,
                    grid.width,
                    grid.height,
                ),
                None => Bounds {
                    origin: p,
                    size: Size::default(),
                },
            }),
            OverlayAnchor::Bounds(bounds) => Some(bounds),
            OverlayAnchor::Node(id) => self.measure(id).map(|m| Bounds {
                origin: m.page,
                size: m.frame.size,
            }),
            OverlayAnchor::Content(id) => self.content_bounds(self.content_anchor(id)),
            OverlayAnchor::Beside { node, edges } => {
                match (self.measure(node), self.measure(edges)) {
                    (Some(n), Some(e)) => Some(if config.placement.is_horizontal() {
                        rect(
                            e.page.x.0,
                            n.page.y.0,
                            e.frame.size.width.0,
                            n.frame.size.height.0,
                        )
                    } else {
                        rect(
                            n.page.x.0,
                            e.page.y.0,
                            n.frame.size.width.0,
                            e.frame.size.height.0,
                        )
                    }),
                    (Some(n), None) => Some(Bounds {
                        origin: n.page,
                        size: n.frame.size,
                    }),
                    _ => None,
                }
            }
        };
        let anchor = match resolved_anchor {
            OverlayAnchor::None => None,
            _ => anchor.or(last_anchor),
        };
        let Some(anchor) = anchor else {
            // A terminal stacks an overlay's boxes over the page by its
            // placement (they clear the Cells behind them): one placed by
            // its insets (a sheet's panel, a toast) is its own anchor.
            let origin = self.framed_within(key, frame, host);
            let own = self.layout.grid().map(|_| crate::overlay::PlacedAnchor {
                bounds: Bounds {
                    origin,
                    size: frame.size,
                },
                node: None,
                placement: config.placement,
            });
            self.set_native_overlay_anchor(key, own);
            return origin;
        };
        let Some(area) = self.overlay_area(key, host) else {
            return frame.origin;
        };
        // A terminal frames a popup's box one Cell outside it (a rounded
        // line, `nsh-platform-tui`): it is placed with that frame, which
        // then sits beside the trigger, never on its row, and lines up
        // with its start or end.
        let ring = self.outside_frame(key);
        let framed = Size {
            width: frame.size.width + ring.width * 2.0,
            height: frame.size.height + ring.height * 2.0,
        };
        let placed = match self.covering(key, config, framed) {
            Some(at) => {
                // Its start on the anchor's (a list as wide as its
                // trigger lines up with it), the cover view's middle on
                // the anchor's (a row taller or shorter than the trigger
                // keeps its text on the trigger's), inside the area as far
                // as it fits.
                let keep = |v: f32, lo: f32, hi: f32, len: f32| v.min(hi - len).max(lo);
                let x = keep(
                    anchor.origin.x.0,
                    area.origin.x.0,
                    area.right().0,
                    framed.width.0,
                );
                let y = keep(
                    anchor.origin.y.0 + (anchor.size.height.0 - at.size.height.0) / 2.0
                        - at.origin.y.0
                        - ring.height.0,
                    area.origin.y.0,
                    area.bottom().0,
                    framed.height.0,
                );
                Placed {
                    origin: point(Points(x), Points(y)),
                    placement: config.placement,
                    available: area.size,
                }
            }
            None => {
                // Beside its anchor (a submenu beside its item) the frame
                // takes the rows around the anchor's: the box's first row
                // is the anchor's (its last, aligned with the end), as a
                // submenu's first item lines up with its item.
                // The frame is a ring outside the box or the panel's own
                // line inside it: a row either way.
                let line = match self.layout.grid() {
                    Some(grid) if self.framed_box(key).is_some() => grid.height,
                    _ => ring.height.0,
                };
                // Elsewhere the overlay's own padding and border are the
                // rows around it: its content, not its edge, lines up with
                // the row beside it, as a submenu's first item is level
                // with its trigger.
                let own = match (resolved_anchor, self.layout.grid()) {
                    (OverlayAnchor::Beside { .. }, None) => self.nodes[key as usize]
                        .layout
                        .map(|l| self.rounded_layout(l)),
                    _ => None,
                };
                let (lead, trail) = match (own, config.placement.is_horizontal()) {
                    (Some(l), true) => (
                        l.padding.top + l.border.top,
                        l.padding.bottom + l.border.bottom,
                    ),
                    (Some(l), false) => (
                        l.padding.left + l.border.left,
                        l.padding.right + l.border.right,
                    ),
                    (None, _) => (0.0, 0.0),
                };
                let anchor = match config.placement.is_horizontal() {
                    true => rect(
                        anchor.origin.x.0,
                        anchor.origin.y.0 - line - lead,
                        anchor.size.width.0,
                        anchor.size.height.0 + line * 2.0 + lead + trail,
                    ),
                    false => rect(
                        anchor.origin.x.0 - lead,
                        anchor.origin.y.0,
                        anchor.size.width.0 + lead + trail,
                        anchor.size.height.0,
                    ),
                };
                // A terminal's frame is the gap: it starts on the row (or
                // the column) after the trigger's, as rounding an offset
                // up to a Cell would leave a blank row between them.
                let config = match self.layout.grid() {
                    Some(_) => OverlayConfig {
                        offset: Points::ZERO,
                        ..config
                    },
                    None => config,
                };
                let rtl = self.nodes[key as usize].rtl;
                let horizontal = config.placement.is_horizontal();
                match (
                    locked_side,
                    self.natural_extent(key, horizontal, frame.size, area, ring),
                ) {
                    // Its size follows the room it is told: the side is
                    // chosen at its natural size (or kept on its opened
                    // side while closing so exiting content cannot flip).
                    (Some(side), Some(natural)) => {
                        let natural = match horizontal {
                            true => Size {
                                width: natural + ring.width * 2.0,
                                ..framed
                            },
                            false => Size {
                                height: natural + ring.height * 2.0,
                                ..framed
                            },
                        };
                        place_fitted_on(anchor, natural, area, &config, side, rtl)
                    }
                    (Some(side), None) => place_on(anchor, framed, area, &config, side, rtl),
                    (None, Some(natural)) => {
                        let natural = match horizontal {
                            true => Size {
                                width: natural + ring.width * 2.0,
                                ..framed
                            },
                            false => Size {
                                height: natural + ring.height * 2.0,
                                ..framed
                            },
                        };
                        place_fitted(anchor, natural, area, &config, rtl)
                    }
                    (None, None) => place(anchor, framed, area, &config, rtl),
                }
            }
        };
        // On the device pixel grid, as every other frame is (`round`): an
        // origin between two pixels (a context menu at the pointer, a
        // popup centred on a trigger of odd width) would have the window
        // resample the whole overlay, its text included, and draw it soft.
        let ratio = self.pixel_ratio();
        let placed = Placed {
            origin: point(
                Points(super::round((placed.origin.x + ring.width).0, ratio)),
                Points(super::round((placed.origin.y + ring.height).0, ratio)),
            ),
            available: framed_room(placed.available, ring),
            ..placed
        };
        // Placed by the platform: where it said it went while its anchor
        // and size are those it was placed for, told the room it was laid
        // out in.
        let placed = match self.overlay_room(host) {
            Some(OverlayRoom::PlacedByPlatform(_)) => {
                let room = self
                    .overlay_layout_room(key, host, Some(anchor))
                    .unwrap_or(placed.available);
                let reported = self
                    .overlay(key)
                    .and_then(|s| s.platform_placed)
                    .filter(|p| p.anchor == anchor && p.size == frame.size);
                Placed {
                    origin: reported.map_or(placed.origin, |p| p.origin),
                    placement: reported.map_or(placed.placement, |p| p.placement),
                    available: room,
                }
            }
            _ => placed,
        };
        let bounds = Bounds {
            origin: placed.origin,
            size: frame.size,
        };
        let node = &self.nodes[key as usize];
        let (id, listens) = (node.id, node.events.contains(EventKind::Position));
        let state = self.overlay_mut(key).expect("overlay");
        if state.placed != Some((placed, bounds)) {
            state.placed = Some((placed, bounds));
            if listens {
                state.told = Some(placed.available);
                self.events.push(crate::element::JsEvent::Event(
                    id,
                    EventKind::Position,
                    EventPayload::Map(vec![
                        (
                            "placement",
                            PayloadValue::Str(placed.placement.name().into()),
                        ),
                        ("bounds", PayloadValue::Bounds(bounds)),
                        ("available", PayloadValue::Size(placed.available)),
                    ]),
                ));
            }
        }
        self.set_native_overlay_anchor(
            key,
            Some(crate::overlay::PlacedAnchor {
                bounds: anchor,
                node: match resolved_anchor {
                    OverlayAnchor::Node(id) => Some(id),
                    _ => None,
                },
                placement: placed.placement,
            }),
        );
        placed.origin
    }

    /// The extent of overlay `key` (laid out at `size`) along its side's
    /// axis (`horizontal`: its width) when its size follows the room it
    /// was told: its max size that way is the `available` it last heard
    /// (a select's list, an app's popup that scrolls past it). That room
    /// may be the other side's, or the side's before its content grew, so
    /// while it holds the overlay to it the core measures the overlay
    /// without it (up to `area`, as large as either side's room can be,
    /// less the terminal's frame `ring`): once per layout, only then.
    /// `None` for any other overlay: its size is its own, placed as it is.
    fn natural_extent(
        &mut self,
        key: Key,
        horizontal: bool,
        size: Size<Points>,
        area: Bounds<Points>,
        ring: Size<Points>,
    ) -> Option<Points> {
        let state = self.overlay(key)?;
        let told = state.told?;
        let layout = self.nodes[key as usize].layout?;
        let max = self.layout.style(layout).max_size;
        let room = framed_room(area.size, ring);
        let (max, told, extent, room) = match horizontal {
            true => (max.width, told.width, size.width, room.width),
            false => (max.height, told.height, size.height, room.height),
        };
        // A max size of the app's own: the overlay's size is its own.
        let taffy::ExpandedLengthPercentageAuto::Length(max) = max.expand() else {
            return None;
        };
        let follows = |room: Points| (max - room.0).abs() <= 0.5;
        if !follows(told) && !state.held.is_some_and(follows) {
            return None;
        }
        let state = self.overlay_mut(key)?;
        state.held = Some(Points(max));
        let state = self.overlay(key)?;
        // Short of the max it is held to: its natural size already.
        if extent.0 < max - 0.5 {
            return Some(extent);
        }
        if let Some(natural) = state.natural {
            return Some(natural);
        }
        let measure = super::leaf_measure(&self.text_engine, &mut self.measure_cache);
        let measured = self
            .layout
            .extent_capped(layout, !horizontal, room.0, measure)?;
        let natural = Points(measured).max(extent);
        self.overlay_mut(key)?.natural = Some(natural);
        Some(natural)
    }

    /// Where unanchored overlay `key`, laid out at `frame` in host
    /// `host`, goes: in a terminal moved so the frame drawn outside its box
    /// (`outside_frame`) stays on the screen, as the box would at its edge
    /// (a toast at the bottom); where it is. A box across the whole screen
    /// (a bottom sheet as wide as it, a drawer as tall) is docked to the
    /// edge it is flush with: it stays there, the frame's side on that edge
    /// off the screen, rather than leave a row for a line under it.
    fn framed_within(&self, key: Key, frame: Bounds<Points>, host: NodeId) -> Point<Points> {
        let (Some((ring, inner)), Some((size, _))) =
            (self.framed_box(key), self.overlay_host_size(host))
        else {
            return frame.origin;
        };
        let spans = |extent: Points, ring: Points, room: Points| extent + ring * 2.0 > room;
        let fit = |at: Points,
                   offset: Points,
                   extent: Points,
                   ring: Points,
                   room: Points,
                   docked: bool| {
            let (first, last) = (at + offset, at + offset + extent);
            let flush = docked && (first.0.abs() < 0.5 || (room - last).0.abs() < 0.5);
            let (start, end) = (first - ring, last + ring);
            if spans(extent, ring, room) || flush {
                at
            } else if start < Points::ZERO {
                at - start
            } else if end > room {
                at - (end - room)
            } else {
                at
            }
        };
        point(
            fit(
                frame.origin.x,
                inner.origin.x,
                inner.size.width,
                ring.width,
                size.width,
                spans(inner.size.height, ring.height, size.height),
            ),
            fit(
                frame.origin.y,
                inner.origin.y,
                inner.size.height,
                ring.height,
                size.height,
                spans(inner.size.width, ring.width, size.width),
            ),
        )
    }

    /// The Cell a terminal frames overlay `key`'s box in, outside it, on
    /// each side (none elsewhere): the painter draws a rounded line around
    /// the first box in it that has a surface, unless it is a docked
    /// summary or the layout kept that box's border (a card's) inside it.
    fn outside_frame(&self, key: Key) -> Size<Points> {
        self.framed_box(key)
            .map_or_else(Size::default, |(ring, _)| ring)
    }

    /// The frame [`Self::outside_frame`] is around in a terminal, and
    /// that box's bounds in overlay `key`.
    fn framed_box(&self, key: Key) -> Option<(Size<Points>, Bounds<Points>)> {
        let grid = self.layout.grid()?;
        let docked = |node: &super::Node| {
            node.props
                .as_ref()
                .is_some_and(|p| p.accessibility.role == crate::AccessibilityRole::Summary)
        };
        // A popup is its line, at every depth of color: the frame around
        // its box takes a Cell each side, and the app's fill of its panel
        // is the popup itself, which the painter does not paint again.
        let ring = Size {
            width: Points(grid.width),
            height: Points(grid.height),
        };
        let mut at = key;
        let mut origin = Point::default();
        loop {
            let n = &self.nodes[at as usize];
            let layout = n.layout.map(|l| self.layout.unrounded_layout(l));
            if at != key
                && let Some(l) = layout
            {
                origin.x += Points(l.location.x);
                origin.y += Points(l.location.y);
            }
            let w = n.view_style.borders.widths;
            let bordered = [w.top, w.right, w.bottom, w.left]
                .iter()
                .any(|&v| v > Points::ZERO);
            if bordered || n.view_style.background_color.0 & 255 != 0 {
                if docked(n) {
                    return None;
                }
                let kept = layout.is_some_and(|l| l.border.top > 0.0 || l.border.left > 0.0);
                let ring = if kept { Size::default() } else { ring };
                let size = layout.map_or_else(Size::default, |l| Size {
                    width: Points(l.size.width),
                    height: Points(l.size.height),
                });
                return Some((ring, Bounds { origin, size }));
            }
            // The list itself with no box of its own: its options are
            // not the popup's box (a highlighted first option's fill
            // would take the frame), so the popup is framed as below.
            let first = if self.is_options(at) {
                None
            } else {
                n.children.iter().find(|&&c| {
                    let c = &self.nodes[c as usize];
                    !c.is_overlay() && c.layout.is_some()
                })
            };
            let Some(&first) = first else {
                // No box of the app's: a popup holding a list (a select's,
                // a menu) is framed around its own box all the same, a
                // terminal's surface for the list.
                let n = &self.nodes[key as usize];
                if docked(n) || !self.holds_list(key, 3) {
                    return None;
                }
                // The layout's own line around the list (a popup's panel
                // takes a Cell each side for it) is the frame already.
                let ring = match self.lined_panel(at, 3) {
                    true => Size::default(),
                    false => ring,
                };
                let size = n.layout.map_or_else(Size::default, |l| {
                    let l = self.layout.unrounded_layout(l);
                    Size {
                        width: Points(l.size.width),
                        height: Points(l.size.height),
                    }
                });
                return Some((
                    ring,
                    Bounds {
                        origin: Point::default(),
                        size,
                    },
                ));
            };
            at = first;
        }
    }

    /// Whether `key` or its first view down to `depth` levels below it has
    /// a line of the layout's (a popup's panel a Cell each side): the
    /// popup's frame already, drawn inside its box.
    fn lined_panel(&self, key: Key, depth: usize) -> bool {
        let n = &self.nodes[key as usize];
        let lined = n.layout.is_some_and(|l| {
            let l = self.layout.unrounded_layout(l);
            l.border.top > 0.0 || l.border.left > 0.0
        });
        lined
            || (depth > 0
                && n.children
                    .iter()
                    .find(|&&c| {
                        let c = &self.nodes[c as usize];
                        !c.is_overlay() && c.layout.is_some()
                    })
                    .is_some_and(|&c| self.lined_panel(c, depth - 1)))
    }

    /// Whether `key` or a view `depth` levels below it is a list of
    /// options or a menu (`nsh-platform-tui` frames the same popups).
    fn holds_list(&self, key: Key, depth: usize) -> bool {
        self.is_options(key)
            || (depth > 0
                && self.nodes[key as usize]
                    .children
                    .iter()
                    .any(|&c| self.holds_list(c, depth - 1)))
    }

    /// Whether `key` is a list of options or a menu.
    fn is_options(&self, key: Key) -> bool {
        self.nodes[key as usize].props.as_ref().is_some_and(|p| {
            matches!(
                p.accessibility.role,
                crate::AccessibilityRole::Listbox | crate::AccessibilityRole::Menu
            )
        })
    }

    /// Finds where each shown overlay goes in the Tab order and mounts it
    /// where that changed ([`crate::ViewProps::tab_after`]): its native
    /// view is at the end of its root view, but its content follows what
    /// comes before it where the app put it, as WAI-ARIA's non-modal
    /// popups have it (a popover's content right after its trigger). A list
    /// of options or a menu keeps its place (a select's list, a menu: they
    /// move the focus with their own keys, and Tab leaves them for the
    /// control after their trigger).
    pub(super) fn order_overlays_for_tab(&mut self) {
        if self.overlay_state.shown_overlays.is_empty() {
            return;
        }
        let mut shown = std::mem::take(&mut self.overlay_scratch);
        shown.clear();
        shown.extend_from_slice(&self.overlay_state.shown_overlays);
        shown.sort_unstable();
        for &key in &shown {
            if self.overlay(key).is_none_or(|s| s.host.is_none())
                || !self.nodes[key as usize].created
            {
                continue;
            }
            let after = if self.holds_options(key, 3) {
                None
            } else {
                self.tab_predecessor(key)
            };
            let state = self.overlay_mut(key).expect("overlay");
            if state.tab_after == after {
                continue;
            }
            state.tab_after = after;
            let node = &self.nodes[key as usize];
            self.mount.push(MountItem::ViewProps {
                id: node.id,
                props: node.mounted_props(),
            });
        }
        self.overlay_scratch = shown;
    }

    /// Whether `key` or a view of its own `depth` levels below it (not of
    /// an overlay inside it) is a list of options or a menu.
    fn holds_options(&self, key: Key, depth: usize) -> bool {
        if self.is_options(key) {
            return true;
        }
        if depth == 0 {
            return false;
        }
        let Some(count) = self.nodes.get(key as usize).map(|n| n.children.len()) else {
            return false;
        };
        (0..count).any(|i| {
            let c = self.nodes[key as usize].children[i];
            self.own_child(key, c)
                && !self.nodes[c as usize].is_overlay()
                && self.holds_options(c, depth - 1)
        })
    }

    /// The native view right before `key` in the app's tree, depth first:
    /// the last one in the subtrees of the siblings before it, else its
    /// parent's, going up. Other overlays' subtrees are not where they
    /// are, so they are passed over.
    fn tab_predecessor(&self, key: Key) -> Option<NodeId> {
        let mut at = key;
        loop {
            let parent = self.nodes[at as usize].parent;
            if parent == NO_KEY {
                return None;
            }
            let siblings = &self.nodes[parent as usize].children;
            let pos = siblings.iter().position(|&c| c == at)?;
            if let Some(last) = siblings[..pos]
                .iter()
                .rev()
                .find_map(|&s| self.last_native_in(s))
            {
                return Some(last);
            }
            let p = &self.nodes[parent as usize];
            if p.created {
                return Some(p.id);
            }
            at = parent;
        }
    }

    /// The last native view in `key`'s subtree, depth first, overlays
    /// passed over. A view without one has none below it either (a culled
    /// one, a span).
    fn last_native_in(&self, key: Key) -> Option<NodeId> {
        let node = &self.nodes[key as usize];
        if node.is_overlay() || !node.created {
            return None;
        }
        node.children
            .iter()
            .rev()
            .find_map(|&c| self.last_native_in(c))
            .or(Some(node.id))
    }

    fn set_native_overlay_anchor(
        &mut self,
        key: Key,
        anchor: Option<crate::overlay::PlacedAnchor>,
    ) {
        // Placed in the area the platform shows its root view's overlays in
        // beyond that root view: the platform draws it there (a terminal
        // grid projects every overlay itself).
        let beyond_root = anchor.is_some()
            && self.layout.grid().is_none()
            && self
                .overlay(key)
                .and_then(|s| s.host)
                .is_some_and(|host| self.overlay_room(host).is_some());
        let Some(state) = self.overlay_mut(key) else {
            return;
        };
        if state.native_anchor == anchor && state.beyond_root == beyond_root {
            return;
        }
        state.native_anchor = anchor;
        state.beyond_root = beyond_root;
        // The room the platform had beside another anchor is not this
        // one's: laid out in the whole room again until it says.
        if state
            .platform_room
            .is_some_and(|(at, _)| anchor.is_none_or(|a| a.bounds != at))
        {
            state.platform_room = None;
            self.needs_layout = true;
        }
        let node = &self.nodes[key as usize];
        if node.created {
            self.mount.push(MountItem::ViewProps {
                id: node.id,
                props: node.mounted_props(),
            });
        }
    }

    /// Where overlay `key`'s `cover` view is in it: taken once both are
    /// laid out and kept while the overlay keeps its size `size` and the
    /// view its frame in its parent, so its content scrolling moves
    /// nothing (a new width once the trigger's is known, a row inserted
    /// before it, the view growing or shrinking, take it again).
    fn covering(
        &mut self,
        key: Key,
        config: OverlayConfig,
        size: Size<Points>,
    ) -> Option<Bounds<Points>> {
        let cover = config.cover?;
        let inner = self.measure(cover)?;
        // Its frame in its parent: a scroll moves the parent's content,
        // not this; a row inserted before it does. Its size too: placed
        // while the overlay's own frame is out, the view still has its
        // former one (its frame comes out after), and the end of the
        // commit, which places the overlay again, must not keep that.
        let place = inner.frame;
        if let Some((at, kept, was)) = self.overlay(key)?.covered
            && kept == size
            && was == place
        {
            return Some(at);
        }
        let id = self.nodes[key as usize].id;
        let outer = self.measure(id)?;
        let at = Bounds {
            origin: point(inner.page.x - outer.page.x, inner.page.y - outer.page.y),
            size: inner.frame.size,
        };
        self.overlay_mut(key)?.covered = Some((at, size, place));
        Some(at)
    }

    /// The box around what view `id` draws in its root view: around its
    /// children's frames, or its own while it has none (laid out ones only).
    /// Only along an axis its style leaves the size `auto` (a wrapper its
    /// parent stretches): along one it sets (a trigger 28 points tall with
    /// its label centered), its own box is what shows.
    fn content_bounds(&self, id: NodeId) -> Option<Bounds<Points>> {
        let own = self.measure(id)?;
        let key = self.key(id).ok()?;
        let mut out: Option<(f32, f32, f32, f32)> = None;
        let count = self.nodes[key as usize].children.len();
        for i in 0..count {
            let c = self.nodes[key as usize].children[i];
            if !self.own_child(key, c) {
                continue;
            }
            let n = &self.nodes[c as usize];
            if n.is_overlay() || n.layout.is_none() {
                continue;
            }
            let Some(m) = self.measure(n.id) else {
                continue;
            };
            let (x0, y0) = (m.page.x.0, m.page.y.0);
            let (x1, y1) = (x0 + m.frame.size.width.0, y0 + m.frame.size.height.0);
            out = Some(match out {
                None => (x0, y0, x1, y1),
                Some((a, b, c, d)) => (a.min(x0), b.min(y0), c.max(x1), d.max(y1)),
            });
        }
        Some(match out {
            // Around the children, and the view's own padding and border
            // around them (a trigger draws those too), within its frame.
            Some((x0, y0, x1, y1)) => {
                let l = self.rounded_layout(self.nodes[key as usize].layout?);
                let (left, top) = (own.page.x.0, own.page.y.0);
                let (right, bottom) =
                    (left + own.frame.size.width.0, top + own.frame.size.height.0);
                let size = self.layout.style(self.nodes[key as usize].layout?).size;
                let auto = taffy::Dimension::auto();
                let (x0, x1) = if size.width == auto {
                    (
                        (x0 - l.padding.left - l.border.left).max(left),
                        (x1 + l.padding.right + l.border.right).min(right),
                    )
                } else {
                    (left, right)
                };
                let (y0, y1) = if size.height == auto {
                    (
                        (y0 - l.padding.top - l.border.top).max(top),
                        (y1 + l.padding.bottom + l.border.bottom).min(bottom),
                    )
                } else {
                    (top, bottom)
                };
                rect(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
            }
            None => Bounds {
                origin: own.page,
                size: own.frame.size,
            },
        })
    }

    /// Whether an overlay with an anchor is shown in the root view (not in
    /// a modal): one whose room [`Core::set_overlay_area`] changes.
    pub(super) fn root_overlay_shown(&self) -> bool {
        self.anchored_overlay_shown_in(ROOT_ID)
    }

    /// Whether an overlay with an anchor is shown in root view `root` (the
    /// surface's, or a modal's): one whose room
    /// [`Core::set_root_overlay_area`] changes.
    pub(super) fn anchored_overlay_shown_in(&self, root: NodeId) -> bool {
        self.overlay_state.shown_overlays.iter().any(|&key| {
            self.overlay(key).is_some_and(|s| s.host == Some(root))
                && self.resolved_anchor(key) != OverlayAnchor::None
        })
    }

    /// Places the shown overlays with an anchor again, at the end of the
    /// commit: their anchors may have moved (the layout, the lists,
    /// scrolling).
    pub(super) fn place_overlays(&mut self) {
        if self.overlay_state.shown_overlays.is_empty() {
            return;
        }
        for i in 0..self.overlay_state.shown_overlays.len() {
            let key = self.overlay_state.shown_overlays[i];
            let anchored = self.overlay(key).is_some_and(|s| s.host.is_some())
                && self.resolved_anchor(key) != OverlayAnchor::None;
            let frame = self.nodes[key as usize].frame;
            // In a terminal an unanchored one is its own anchor
            // (`overlay_origin`), which its layout set.
            if !anchored && self.layout.grid().is_none() {
                self.set_native_overlay_anchor(key, None);
            }
            if !anchored || !self.nodes[key as usize].created || frame.size.width.0.is_nan() {
                continue;
            }
            let origin = self.overlay_origin(key, frame);
            if origin != frame.origin {
                self.set_frame(
                    key,
                    Bounds {
                        origin,
                        size: frame.size,
                    },
                );
            }
        }
    }
}

/// The style of an overlay's wrapper: the box `size` it is laid out in.
fn sized(size: Size<Points>) -> taffy::Style {
    taffy::Style {
        size: taffy::Size {
            width: taffy::Dimension::length(size.width.0),
            height: taffy::Dimension::length(size.height.0),
        },
        ..taffy::Style::default()
    }
}

/// The room inside `room` left to a box a terminal frames `ring` outside
/// it on each side ([`Core::outside_frame`]): what its layout, the size it
/// is measured at and the `available` it is told all keep to, so its frame
/// fits where the box is placed.
fn framed_room(room: Size<Points>, ring: Size<Points>) -> Size<Points> {
    Size {
        width: (room.width - ring.width * 2.0).max(Points::ZERO),
        height: (room.height - ring.height * 2.0).max(Points::ZERO),
    }
}

/// The view an overlay is anchored to.
fn anchor_node(state: &OverlayState) -> Option<NodeId> {
    match state.config.anchor {
        OverlayAnchor::Node(id)
        | OverlayAnchor::Content(id)
        | OverlayAnchor::Beside { node: id, .. } => Some(id),
        _ => None,
    }
}

/// The view excluded from `onPressOutside` alongside the overlay itself.
fn outside_node(state: &OverlayState) -> Option<NodeId> {
    match state.trigger {
        Some(id) => id,
        None => anchor_node(state),
    }
}
