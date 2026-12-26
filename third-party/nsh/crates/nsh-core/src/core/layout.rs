//! Layout, origins and headers.

use super::*;

/// The declared widths stay on the view. Use the same CSS border widths
/// for Taffy and painting, including the Android and Windows painters'
/// tolerance for a whole pixel expressed as `n / ratio` points.
fn used_widths(widths: crate::Edges<Points>, ratio: Option<f32>) -> crate::Edges<Points> {
    let Some(ratio) = ratio else { return widths };
    widths.map(|w| {
        if w.0 > 0.0 {
            Points((w.0 * ratio + 1e-3).floor().max(1.0) / ratio)
        } else {
            *w
        }
    })
}

fn layout_border(widths: crate::Edges<Points>) -> taffy::Rect<taffy::LengthPercentage> {
    let [top, right, bottom, left] = widths
        .to_array()
        .map(|w| taffy::LengthPercentage::length(w.0));
    taffy::Rect {
        top,
        right,
        bottom,
        left,
    }
}

impl<M: TextEngine> Core<M> {
    /// Terminal borders occupy Cells and are resolved by terminal_layout.
    pub(super) fn border_ratio(&self) -> Option<f32> {
        self.layout.grid().is_none().then_some(self.pixel_ratio())
    }

    pub(super) fn used_borders(&self, widths: crate::Edges<Points>) -> crate::Edges<Points> {
        used_widths(widths, self.border_ratio())
    }

    /// Resolve once before sharing a style, never during leaf measurement.
    pub(super) fn prepare_borders(&self, layout: &mut taffy::Style, view: &ViewStyle) {
        let widths = view.borders.widths;
        if widths != crate::Edges::default() {
            layout.border = layout_border(self.used_borders(widths));
        }
    }

    /// Rebuild from the declared widths, not from the last screen's pixels.
    /// Include unmounted nodes and saved span styles for when they reappear.
    pub(super) fn resnap_borders(&mut self, old: Option<f32>) {
        let new = self.border_ratio();
        if old == new {
            return;
        }
        self.resolved_styles.retain(|_, s| {
            s.view
                .as_ref()
                .is_none_or(|v| v.borders.widths == crate::Edges::default())
        });
        let changed: Vec<_> = self
            .nodes
            .iter()
            .filter_map(|(key, node)| {
                let widths = node.view_style.borders.widths;
                if widths == crate::Edges::default() {
                    return None;
                }
                let used = used_widths(widths, new);
                (used != used_widths(widths, old)).then_some((key as Key, layout_border(used)))
            })
            .collect();
        for (key, border) in changed {
            let node = &mut self.nodes[key as usize];
            if let Some(base) = node
                .rare
                .as_deref_mut()
                .and_then(|r| r.base_layout.as_mut())
            {
                base.border = border;
                self.sync_layout_style(key);
            } else if let Some(id) = node.layout {
                let mut style = self.layout.style(id).clone();
                style.border = border;
                self.layout.set_style(id, style);
            }
            self.mark(key, dirty::VIEW);
            self.mark_parent_corners(key);
        }
    }

    /// Where the layout of the node around `layout` is in its layout root
    /// (the sum of the unrounded locations above it), as Taffy's rounding
    /// carries it down: added from the root down, in Taffy's order, so the
    /// sum is the same to the last bit of an `f32` (an edge at x.5 rounds
    /// one way or the other on it).
    pub(super) fn positioning_parent(&self, layout: LayoutId) -> Option<LayoutId> {
        let mut parent = self.layout.parent(layout)?;
        match self.layout.style(layout).position {
            Position::Absolute => {
                while !self.layout.style(parent).position.is_positioned() {
                    let Some(above) = self.layout.parent(parent) else {
                        break;
                    };
                    parent = above;
                }
            }
            Position::Fixed => {
                while let Some(above) = self.layout.parent(parent) {
                    parent = above;
                }
            }
            _ => {}
        }
        Some(parent)
    }

    pub(super) fn layout_origin(&self, layout: LayoutId) -> taffy::Point<f32> {
        let mut above = Vec::new();
        let mut at = self.positioning_parent(layout);
        while let Some(node) = at {
            above.push(node);
            at = self.positioning_parent(node);
        }
        above
            .iter()
            .rev()
            .fold(taffy::Point::ZERO, |origin, &node| {
                let l = self.layout.unrounded_layout(node);
                taffy::Point {
                    x: origin.x + l.location.x,
                    y: origin.y + l.location.y,
                }
            })
    }

    /// `layout`'s layout, rounded to the surface's device pixels as Taffy's
    /// rounding pass rounds to whole points ([`rounded`]); on a grid
    /// surface, to its whole Cells.
    pub(super) fn rounded_layout(&self, layout: LayoutId) -> taffy::Layout {
        rounded(
            self.layout.unrounded_layout(layout),
            self.containing_origin(layout),
            self.frame_ratio(),
        )
    }

    /// The [`Origin`] of the box `layout` is placed in: the node around
    /// it, or its containing block ([`Core::positioning_parent`]).
    pub(super) fn containing_origin(&self, layout: LayoutId) -> Origin {
        self.positioning_parent(layout)
            .map_or(Origin::default(), |parent| self.box_origin(parent))
    }

    /// `layout`'s own box as the [`Origin`] of the nodes placed in it.
    pub(super) fn box_origin(&self, layout: LayoutId) -> Origin {
        let origin = self.layout_origin(layout);
        let l = self.layout.unrounded_layout(layout);
        Origin::of(
            taffy::Point {
                x: origin.x + l.location.x,
                y: origin.y + l.location.y,
            },
            l.size,
            self.frame_ratio(),
        )
    }

    /// What frames are rounded to, per axis, in "pixels" per point: the
    /// surface's device pixels, or on a grid surface its Cells (one Cell a
    /// pixel: [`terminal_layout::Grid::ratio`]).
    pub(super) fn frame_ratio(&self) -> taffy::Size<f32> {
        match self.layout.grid() {
            Some(grid) => grid.ratio(),
            None => {
                let ratio = self.pixel_ratio();
                taffy::Size {
                    width: ratio,
                    height: ratio,
                }
            }
        }
    }

    /// The surface's Cell size is now `cell` (`None`: it is no grid):
    /// styles are put on the grid, or taken off it, and everything is laid
    /// out again ([`grid`]).
    pub(super) fn cell_changed(&mut self, cell: Option<Size<Points>>, dark: bool) {
        let grid = cell
            .and_then(terminal_layout::Grid::new)
            .map(|g| g.with_page(dark));
        let cell = grid.map(|g| Size::new(Points(g.width), Points(g.height)));
        if self.measure_cache.set_cell(cell) {
            self.fonts_changed();
        }
        let toggled_grid = self.layout.grid().is_some() != grid.is_some();
        let before: Vec<(Key, bool)> = if toggled_grid {
            self.nodes
                .iter()
                .filter(|(_, n)| n.created)
                .filter_map(|(k, n)| Some((k as Key, self.layout.displays_none(n.layout?))))
                .collect()
        } else {
            Vec::new()
        };
        if self.layout.set_grid(grid) {
            self.dirty_overlays();
            self.needs_layout = true;
            for (key, was_hidden) in before {
                self.sync_layout_hidden(key, was_hidden);
            }
        }
    }

    /// The device pixels per point layouts and text measurements are rounded
    /// to: the environment's pixel ratio ([`MeasureCache::pixel_ratio`]).
    pub(super) fn pixel_ratio(&self) -> f32 {
        self.measure_cache.pixel_ratio()
    }

    /// The surface's pixel ratio is now `ratio`: frames are rounded to its
    /// device pixels and text is measured in them, so a new ratio measures
    /// text again and sends every frame that moves.
    pub(super) fn pixel_ratio_changed(&mut self, ratio: f32) {
        if !self.measure_cache.set_pixel_ratio(ratio) {
            return;
        }
        self.fonts_changed();
        let layouts: Vec<LayoutId> = self
            .nodes
            .iter()
            .filter(|(_, n)| n.created)
            .filter_map(|(_, n)| n.layout)
            .collect();
        for layout in layouts {
            self.layout.mark_dirty(layout);
        }
        self.needs_layout = true;
    }

    /// Lays out the main tree if it changed. Returns true if it did.
    pub(super) fn layout_main(&mut self) -> bool {
        let root = self.nodes[self.root as usize].layout.expect("root layout");
        let available = taffy::Size {
            width: AvailableSpace::Definite(self.viewport.width.0),
            height: AvailableSpace::Definite(self.viewport.height.0),
        };
        // A clean root has nothing new to lay out, nor frames to emit.
        let main = self.layout.dirty(root);
        if main {
            // A main window that fits its content: laid out at its
            // content's size on those sides ([`Core::fit_window`]).
            let (fitting, fitted) = self
                .windows
                .get(&crate::ROOT_ID)
                .map_or(((false, false), false), |r| (r.fits(), r.fitted.is_some()));
            let mut available = available;
            if fitting != (false, false) || fitted {
                let mut style = root_style(self.viewport);
                if fitting.0 {
                    available.width = AvailableSpace::MaxContent;
                    style.size.width = taffy::Dimension::auto();
                }
                if fitting.1 {
                    available.height = AvailableSpace::MaxContent;
                    style.size.height = taffy::Dimension::auto();
                }
                self.layout.set_style(root, style);
            }
            self.layout_root(root, available);
            self.fit_window(self.root, root);
        }
        main
    }

    /// Lays out screens, modals and header items whose size or content
    /// changed, outer ones first (a stack may live in a modal), and emits
    /// their frames.
    pub(super) fn layout_roots(&mut self) {
        if self.roots.is_empty() && self.overlay_state.shown_overlays.is_empty() {
            return;
        }
        let mut order: Vec<(u32, Key)> = self
            .roots
            .iter()
            .chain(self.overlay_state.shown_overlays.iter())
            .filter(|&&k| {
                let n = &self.nodes[k as usize];
                n.created && n.parent != NO_KEY
            })
            .map(|&k| (self.root_depth(k), k))
            .collect();
        order.sort_unstable();
        for (_, key) in order {
            self.layout_detached(key);
        }
    }

    /// Input accessory `key` was attached to the tree (or detached): the
    /// inputs that name it are configured again.
    pub(super) fn accessory_attached(&mut self, key: Key, attached: bool) {
        let node = &self.nodes[key as usize];
        let Some(name) = node.root.as_ref().and_then(|r| r.native_id.clone()) else {
            return;
        };
        let id = node.id;
        if attached {
            self.accessories.insert(name.clone(), id);
        } else if self.accessories.get(&name) == Some(&id) {
            self.accessories.remove(&name);
        } else {
            return;
        }
        let inputs: Vec<Key> = self
            .nodes
            .iter()
            .filter(|(_, n)| {
                n.input
                    .as_ref()
                    .is_some_and(|i| i.config.accessory_id.as_deref() == Some(&*name))
            })
            .map(|(k, _)| k as Key)
            .collect();
        for k in inputs {
            self.mark(k, dirty::INPUT);
        }
    }

    /// Number of screens / modals / header items above `key`.
    pub(super) fn root_depth(&self, mut key: Key) -> u32 {
        let mut depth = 0;
        key = self.nodes[key as usize].parent;
        while key != NO_KEY {
            let n = &self.nodes[key as usize];
            if n.is_layout_root() {
                depth += 1;
            }
            key = n.parent;
        }
        depth
    }

    /// How far the system UI at the top (status bar) reaches into `key`:
    /// its root's top inset minus its offset in that root.
    pub(super) fn top_overlap(&self, key: Key) -> f32 {
        let mut y = 0.0;
        let mut k = key;
        loop {
            let n = &self.nodes[k as usize];
            if k == self.root {
                return (self.safe_area.top.0 - y).max(0.0);
            }
            if n.is_layout_root() {
                let inset = match n.kind {
                    Kind::Modal => n.root.as_ref().map_or(0.0, |r| r.insets.top.0),
                    _ => 0.0,
                };
                return (inset - y).max(0.0);
            }
            if !n.frame.origin.y.0.is_nan() {
                y += n.frame.origin.y.0;
            }
            if n.parent == NO_KEY {
                return 0.0;
            }
            k = n.parent;
        }
    }

    /// The platform draws a header of its own above screens (iOS,
    /// Android); without one ([`crate::NO_NATIVE_HEADER`]) a screen's
    /// `header` slot is placed at its top.
    pub(super) fn native_header(&self) -> bool {
        self.header_heights.get() != crate::NO_NATIVE_HEADER
    }

    /// Whether the screen's native header draws a large title: only UIKit
    /// has one. Elsewhere (Android) `headerLargeTitle` changes nothing and
    /// the content stays below the opaque bar.
    pub(super) fn native_large_title(&self, screen: &ScreenConfig) -> bool {
        screen.large_title && self.components.environment.os == crate::platform::Os::Ios
    }

    /// The size of screen `key`: its stack's (`None` outside a stack).
    pub(super) fn screen_size(&self, key: Key) -> Option<Size<Points>> {
        let parent = self.nodes[key as usize].parent;
        let p = self.nodes.get(parent as usize)?;
        let stack_layout = p.layout.filter(|_| p.kind == Kind::Stack)?;
        let s = self.rounded_layout(stack_layout).size;
        Some(size_pt(s.width, s.height))
    }

    /// The `header` slot item of screen `key`, once created.
    pub(super) fn header_slot(&self, key: Key) -> Option<Key> {
        self.nodes[key as usize]
            .children
            .iter()
            .copied()
            .find(|&c| {
                let n = &self.nodes[c as usize];
                n.kind == Kind::HeaderItem
                    && n.created
                    && n.root
                        .as_ref()
                        .is_some_and(|r| r.slot == HeaderSlot::Header)
            })
    }

    /// Whether `key` is in a drawn `header` slot (without a native header)
    /// whose screen is out of the layout ([`Core::displays_none`]):
    /// `display: none` on it, its stack or a view above them, as around
    /// top-level tabs that keep their stacks mounted (#4348).
    pub(super) fn drawn_header_hidden(&self, key: Key) -> bool {
        if self.native_header() {
            return false;
        }
        // The layout root `key` is in.
        let mut k = key;
        while !self.nodes[k as usize].is_layout_root() {
            k = self.nodes[k as usize].parent;
            if k == NO_KEY {
                return false;
            }
        }
        let n = &self.nodes[k as usize];
        if n.kind != Kind::HeaderItem
            || n.root.as_ref().is_none_or(|r| r.slot != HeaderSlot::Header)
        {
            return false;
        }
        self.displays_none(n.parent)
    }

    /// The borders of the screen owning a drawn `header` slot (`HeaderSlot::Header`
    /// without a native header), so the header sits inside the screen's border box
    /// just like the screen's body and does not cover its borders.
    pub(super) fn drawn_header_border(&self, key: Key) -> crate::Edges<Points> {
        if self.native_header() {
            return crate::Edges::default();
        }
        let node = &self.nodes[key as usize];
        if node.kind != Kind::HeaderItem
            || !node
                .root
                .as_ref()
                .is_some_and(|r| r.slot == HeaderSlot::Header)
        {
            return crate::Edges::default();
        }
        let parent = node.parent;
        if parent == NO_KEY {
            return crate::Edges::default();
        }
        self.used_borders(self.nodes[parent as usize].view_style.borders.widths)
    }

    /// Without a native header: the height of screen `key`'s `header` slot,
    /// laid out first (as wide as the screen), 0 without one.
    pub(super) fn drawn_header(&mut self, key: Key) -> f32 {
        let Some(item) = self.header_slot(key) else {
            return 0.0;
        };
        self.layout_detached(item);
        self.nodes[item as usize]
            .layout
            .map_or(0.0, |l| self.rounded_layout(l).size.height)
    }

    pub(super) fn layout_detached(&mut self, key: Key) {
        if self.nodes[key as usize].is_overlay() {
            self.layout_overlay(key);
            return;
        }
        let native_header = self.native_header();
        let drawn_header = if !native_header && self.nodes[key as usize].kind == Kind::Screen {
            self.drawn_header(key)
        } else {
            0.0
        };
        let title_room = {
            let n = &self.nodes[key as usize];
            let title = native_header
                && n.kind == Kind::HeaderItem
                && n.root.as_ref().is_some_and(|r| r.slot == HeaderSlot::Title);
            let parent = n.parent;
            if title && parent != NO_KEY {
                self.title_room(parent).unwrap_or(0.0)
            } else {
                0.0
            }
        };
        let node = &self.nodes[key as usize];
        let (Some(layout), kind, parent) = (node.layout, node.kind, node.parent) else {
            return;
        };
        let root = node.root.as_ref().expect("root state");
        let (size, header, available) = match kind {
            Kind::Screen => {
                let Some(size) = self.screen_size(key) else {
                    return;
                };
                let c = &root.screen;
                let large_title = self.native_large_title(c);
                let measured = root
                    .header
                    .filter(|_| !large_title && !c.header_transparent);
                let header = if !native_header {
                    drawn_header
                } else if !c.header_visible {
                    0.0
                } else if let Some(measured) = measured {
                    measured
                } else {
                    let bar = if large_title {
                        self.header_heights().1
                    } else {
                        self.header_heights().0
                    };
                    bar.0 + self.top_overlap(parent)
                };
                (size, header, definite(size))
            }
            // A screen's `header` without a native header: as wide as the
            // screen inside its borders, as tall as its content.
            Kind::HeaderItem if !native_header && root.slot == HeaderSlot::Header => {
                let Some(mut screen) = self.screen_size(parent) else {
                    return;
                };
                // Out of sight with its screen: of no width, so showing it
                // again changes what it was laid out for (even where Taffy
                // kept the hidden stack's former size) and emits its frames.
                if self.drawn_header_hidden(key) {
                    screen = Size::default();
                } else {
                    let border = self.drawn_header_border(key);
                    screen.width =
                        Points((screen.width.0 - border.left.0 - border.right.0).max(0.0));
                }
                (
                    size_pt(screen.width.0, 0.0),
                    0.0,
                    taffy::Size {
                        width: AvailableSpace::Definite(screen.width.0),
                        height: AvailableSpace::MaxContent,
                    },
                )
            }
            // A native header's title view: at its content's width, at most
            // the room the bar leaves between its items (as the toolbar's own
            // title), so a long title shrinks instead of running under them.
            Kind::HeaderItem if native_header && root.slot == HeaderSlot::Title => (
                Size::default(),
                title_room,
                taffy::Size {
                    width: AvailableSpace::MaxContent,
                    height: AvailableSpace::MaxContent,
                },
            ),
            Kind::Modal => {
                // A window whose size is not known yet: its content's.
                let known = self.root_view_size(key);
                let size = known.unwrap_or_default();
                let mut available = match known {
                    Some(size) => definite(size),
                    None => taffy::Size {
                        width: AvailableSpace::MaxContent,
                        height: AvailableSpace::MaxContent,
                    },
                };
                // A window that fits its content: laid out at its content's
                // size on those sides ([`Core::fit_window`]).
                let (width, height) = self
                    .windows
                    .get(&node.id)
                    .map_or((false, false), |r| r.fits());
                if width {
                    available.width = AvailableSpace::MaxContent;
                }
                if height {
                    available.height = AvailableSpace::MaxContent;
                }
                (size, 0.0, available)
            }
            // As wide as the window, as tall as its content.
            Kind::InputAccessory => (
                size_pt(self.viewport.width.0, 0.0),
                0.0,
                taffy::Size {
                    width: AvailableSpace::Definite(self.viewport.width.0),
                    height: AvailableSpace::MaxContent,
                },
            ),
            _ => (
                Size::default(),
                0.0,
                taffy::Size {
                    width: AvailableSpace::MaxContent,
                    height: AvailableSpace::MaxContent,
                },
            ),
        };
        let hidden = parent != NO_KEY && self.displays_none(parent);
        let header_border = self.drawn_header_border(key);
        let origin_changed = kind == Kind::HeaderItem
            && !native_header
            && root.slot == HeaderSlot::Header
            && !self.drawn_header_hidden(key)
            && node.frame.origin != Point::new(header_border.left, header_border.top);
        let changed = root.laid_out != Some((size, header))
            || root.laid_out_hidden != hidden
            || origin_changed;
        if !changed && !self.layout.dirty(layout) {
            return;
        }
        if kind == Kind::HeaderItem && native_header && root.slot == HeaderSlot::Title {
            let mut style = self.layout.style(layout).clone();
            style.max_size.width = if header > 0.0 {
                taffy::LengthPercentageAuto::length(header)
            } else {
                taffy::LengthPercentageAuto::auto()
            };
            self.layout.set_style(layout, style);
        } else if kind == Kind::InputAccessory
            || (kind == Kind::HeaderItem && size.width > Points::ZERO)
        {
            let mut style = self.layout.style(layout).clone();
            style.size.width = taffy::Dimension::length(size.width.0);
            self.layout.set_style(layout, style);
        } else if kind != Kind::HeaderItem {
            let config_padding = match kind {
                // Large titles and transparent headers lay the content out
                // under the native header (scroll views inset themselves
                // natively).
                Kind::Screen
                    if native_header
                        && (root.screen.header_transparent
                            || self.native_large_title(&root.screen)) =>
                {
                    0.0
                }
                _ => header,
            };
            let mut style = self.nodes[key as usize]
                .rare()
                .base_layout
                .as_deref()
                .cloned()
                .unwrap_or_default();
            style.size = taffy::Size {
                width: taffy::Dimension::length(size.width.0),
                height: taffy::Dimension::length(size.height.0),
            };
            if kind == Kind::Modal {
                let id = self.nodes[key as usize].id;
                let (mut width, mut height) =
                    self.windows.get(&id).map_or((false, false), |r| r.fits());
                if self.root_view_size(key).is_none() {
                    (width, height) = (true, true);
                }
                if width {
                    style.size.width = taffy::Dimension::auto();
                }
                if height {
                    style.size.height = taffy::Dimension::auto();
                }
            }
            if config_padding > 0.0 {
                let base = match style.padding.top.into_raw() {
                    raw if raw.tag() == taffy::CompactLength::LENGTH_TAG => raw.value(),
                    _ => 0.0,
                };
                style.padding.top = taffy::LengthPercentage::length(base + config_padding);
            }
            self.layout.set_style(layout, style);
        }
        let header_changed = root.laid_out.is_none_or(|(_, h)| h != header);
        let root_state = self.nodes[key as usize].root.as_mut().expect("root state");
        root_state.laid_out = Some((size, header));
        root_state.laid_out_hidden = hidden;
        self.layout_root(layout, available);
        if kind == Kind::Modal {
            self.fit_window(key, layout);
        }
        if origin_changed {
            self.nodes[key as usize].emitted = None;
        }
        self.emit_frames(key);
        let screen = match kind {
            Kind::Screen if header_changed => Some(key),
            Kind::HeaderItem if self.header_item_emptied(key) => Some(parent),
            _ => None,
        };
        if let Some(screen) = screen {
            self.emit_screen_config(screen);
        }
    }

    /// Header item `key` was laid out: records whether a leading,
    /// trailing or title one has no width (its content is gone, or shows nothing)
    /// and answers whether that changed, so its screen's options go out
    /// again with the bar's item left out or put back.
    pub(super) fn header_item_emptied(&mut self, key: Key) -> bool {
        let width = self.nodes[key as usize]
            .layout
            .map_or(0.0, |l| self.rounded_layout(l).size.width);
        let root = self.nodes[key as usize].root.as_mut().expect("root state");
        if root.slot == HeaderSlot::Header {
            return false;
        }
        let empty = width <= 0.0;
        std::mem::replace(&mut root.empty, empty) != empty
    }

    /// The width a native header leaves screen `key`'s title view: the
    /// screen's, less the bar's insets, the back button and the leading and
    /// trailing items (laid out first). `None` outside a stack.
    pub(super) fn title_room(&mut self, key: Key) -> Option<f32> {
        /// The bar's inset at either end, and the gap after an item.
        const INSET: f32 = 16.0;
        /// The back button's room, its inset included.
        const BACK: f32 = 56.0;
        /// The room of a native bar button.
        const BUTTON: f32 = 48.0;
        let width = self.screen_size(key)?.width.0;
        let items: Vec<(Key, HeaderSlot)> = self.nodes[key as usize]
            .children
            .iter()
            .filter_map(|&c| {
                let n = &self.nodes[c as usize];
                let slot = n.root.as_ref()?.slot;
                (n.kind == Kind::HeaderItem
                    && n.created
                    && matches!(slot, HeaderSlot::Left | HeaderSlot::Right))
                .then_some((c, slot))
            })
            .collect();
        let mut room = width - 2.0 * INSET;
        let (mut left, mut right) = (false, false);
        for (item, slot) in items {
            self.layout_detached(item);
            let w = self.nodes[item as usize]
                .layout
                .map_or(0.0, |l| self.rounded_layout(l).size.width);
            room -= w + INSET;
            match slot {
                HeaderSlot::Left => left = true,
                _ => right = true,
            }
        }
        let screen = &self.nodes[key as usize];
        let config = &screen.root.as_ref()?.screen;
        if !right && !config.right_items.is_empty() {
            room -= config.right_items.len() as f32 * BUTTON;
        }
        if !left && !config.left_items.is_empty() {
            room -= config.left_items.len() as f32 * BUTTON;
        }
        // Not the stack's first screen: a back button leads the bar.
        let first = self.nodes[screen.parent as usize].children.first() == Some(&key);
        if !left && config.back_visible && !first {
            room -= BACK;
        }
        Some(room.max(1.0))
    }

    pub(super) fn modal_config(&self, key: Key, root: &RootState) -> ModalConfig {
        let mut config = root.modal.clone();
        config.window = self.window_of(key);
        if let Some(name) = root.zoom_transition.as_deref() {
            let scope = self.shared_scope(key).map(|s| &**s);
            config.zoom_source = self.shared_source(name, scope, key);
            config.zoom_target = self.dialog_zoom_target(name, scope, self.nodes[key as usize].id);
        }
        config
    }

    /// The options of screen `key`, with its header items.
    pub(super) fn screen_config(&self, key: Key) -> Option<ScreenConfig> {
        let node = &self.nodes[key as usize];
        let root = node.root.as_ref().filter(|_| node.kind == Kind::Screen)?;
        let mut config = root.screen.clone();
        config.header_height = Points(root.laid_out.map_or(0.0, |(_, h)| h));
        config.zoom_source = root.zoom_transition.as_deref().and_then(|name| {
            // In the page's own scope, as a hero's source is.
            let scope = self.shared_scope(key).map(|s| &**s);
            self.shared_source(name, scope, key)
        });
        for &c in &node.children {
            let child = &self.nodes[c as usize];
            if child.kind != Kind::HeaderItem || !child.created {
                continue;
            }
            let slot = child.root.as_ref().map_or(HeaderSlot::Left, |r| r.slot);
            // A side's item with nothing to show leaves the bar without a
            // button there, unless the platform's own button stands in for
            // it (and presses it).
            let empty = child.root.as_ref().is_some_and(|r| r.empty);
            let system = match slot {
                HeaderSlot::Left => {
                    config.left_system_item.is_some() || config.left_symbol.is_some()
                }
                HeaderSlot::Right => {
                    config.right_system_item.is_some() || config.right_symbol.is_some()
                }
                // An empty title view gives the platform's title text back.
                HeaderSlot::Title => false,
                HeaderSlot::Header => true,
            };
            if empty && !system {
                continue;
            }
            let target = match slot {
                HeaderSlot::Left => &mut config.left,
                HeaderSlot::Right => &mut config.right,
                HeaderSlot::Title => &mut config.title_view,
                HeaderSlot::Header => &mut config.header_view,
            };
            *target = Some(child.id);
        }
        if let Some(colors) = self.header_colors(key) {
            config.background_color = colors.background;
            config.title_color = colors.title;
            config.tint_color = colors.tint;
        }
        Some(config)
    }

    /// Lays out the list cells that changed: items at their column's
    /// width, the header, footer and empty placeholder at the content's.
    pub(super) fn layout_cells(&mut self) {
        for i in 0..self.lists.len() {
            let key = self.lists[i];
            let list = &self.nodes[key as usize];
            let Some(list_layout) = list.layout else {
                continue;
            };
            let state = list.list.as_ref().expect("list");
            let horizontal = state.horizontal;
            let l = self.rounded_layout(list_layout);
            let size = l.size;
            let cross = if !state.parent {
                let size = if horizontal { size.height } else { size.width };
                (size - self.list_border(key, &l).1.1).max(0.0)
            } else if horizontal {
                // In its parent's viewport: the cells fill its content box.
                (size.height - l.border.top - l.border.bottom - l.padding.top - l.padding.bottom)
                    .max(0.0)
            } else {
                (size.width - l.border.left - l.border.right - l.padding.left - l.padding.right)
                    .max(0.0)
            };
            // In a terminal its scroll bar takes a column (a row) of its own
            // once the content overflows, as a scroll view's does.
            let cross = if state.parent {
                cross
            } else {
                let main = if horizontal {
                    size.width - l.border.left - l.border.right - l.padding.left - l.padding.right
                } else {
                    size.height - l.border.top - l.border.bottom - l.padding.top - l.padding.bottom
                };
                let room = self.layout.list_bar_room(list_layout, horizontal);
                if room > 0.0 && state.content_len() > main + 0.5 {
                    (cross - room).max(0.0)
                } else {
                    cross
                }
            };
            let cell = self
                .layout
                .grid()
                .map(|g| if horizontal { g.height } else { g.width });
            let item_cross = state.column(cross, 0, cell).1;
            let extra_cross = state.full_width(cross).1;
            let stretch = state
                .content
                .align_items
                .is_none_or(|a| a == taffy::AlignItems::STRETCH);
            let available = |c: f32| {
                let cross = if stretch {
                    AvailableSpace::Definite(c)
                } else {
                    AvailableSpace::MaxContent
                };
                if horizontal {
                    taffy::Size {
                        width: AvailableSpace::MaxContent,
                        height: cross,
                    }
                } else {
                    taffy::Size {
                        width: cross,
                        height: AvailableSpace::MaxContent,
                    }
                }
            };
            // Laying out even a clean root costs a tree walk (taffy rounds the
            // whole subtree), so only dirty cells are laid out again — all
            // of them when the list's cross size or columns changed.
            let list_state = self.nodes[key as usize].list.as_mut().expect("list");
            let resized = list_state.cells_cross != cross;
            list_state.resized |= resized;
            list_state.cells_cross = cross;
            let cells = std::mem::take(&mut self.nodes[key as usize].children);
            for &cell in &cells {
                let node = &self.nodes[cell as usize];
                // Its built-in bar: laid out by `layout_scrollbars`.
                let (Some(cell_layout), false) = (node.layout, node.decoration) else {
                    continue;
                };
                let c = match node.slot {
                    Some(CellSlot::Item(_)) | None => item_cross,
                    Some(_) => extra_cross,
                };
                self.layout.set_host(cell_layout, list_layout);
                if resized || self.layout.dirty(cell_layout) {
                    self.layout_root(cell_layout, available(c));
                    self.nodes[cell as usize].relaid = true;
                    // What its row costs sets the list's overscan.
                    if let Some(CellSlot::Item(slot)) = self.nodes[cell as usize].slot {
                        let views = self.views_in(cell);
                        let list = self.nodes[key as usize].list.as_mut().expect("list");
                        list.cell_laid_out(slot, views);
                    }
                }
            }
            self.nodes[key as usize].children = cells;
        }
    }

    /// The native views at `key` and under it: the nodes with a layout
    /// node. Walked only for a cell just laid out, whose layout walked the
    /// same subtree. A list in it counts as one view: its cells are layout
    /// roots of their own, costed by that list.
    pub(super) fn views_in(&self, key: Key) -> u32 {
        let node = &self.nodes[key as usize];
        let own = u32::from(node.layout.is_some());
        node.children.iter().fold(own, |n, &c| {
            let views = if self.nodes[c as usize].list.is_some() {
                1
            } else {
                self.views_in(c)
            };
            n.saturating_add(views)
        })
    }

    /// Prepares the texts under `roots` that are about to be measured for
    /// the first time, together ([`TextEngine::prepare_batch`]): a page of
    /// new texts is prepared on several threads where the engine can, not
    /// one by one as the layout reaches each. Texts with a layout already,
    /// those whose size is kept for the width their style gives them (the
    /// cells of a page shown again) or far from the screen (estimated,
    /// `cull.rs`) are left to the layout, which may not need to prepare
    /// them.
    pub(super) fn prepare_new_texts(&mut self, roots: &[LayoutId]) {
        let mut found = Vec::new();
        for &root in roots {
            self.layout.each_dirty_context(root, |node, cx| {
                if let LeafContext::Text(t) = cx
                    && t.prepared.is_none()
                    && t.laid_out.is_none()
                    && t.cache.is_none()
                    && !t.deferred
                    && !t.text.text.is_empty()
                    && !styled_content_width(self.layout.style(node)).is_some_and(|width| {
                        self.measure_cache
                            .get(t.layout_hash, Some(Points(width)))
                            .is_some()
                    })
                {
                    found.push(node);
                }
            });
        }
        // Nested boundaries reach a text twice.
        found.sort_unstable_by_key(|&node| u64::from(node));
        found.dedup();
        self.prepare_texts(found);
    }

    /// Prepares `found`, distinct text blocks about to be measured, as one
    /// batch, unless they are few: those are prepared as they are measured.
    ///
    /// A text takes the typesetting state an equal text of this commit
    /// already has ([`crate::text::SharedPrepared`]). Equal texts that are
    /// still to be prepared make one request, and share the state the
    /// batch returns for it.
    pub(super) fn prepare_texts(&mut self, found: Vec<LayoutId>) {
        /// Below this many, the batch costs more than it saves.
        const MIN_BATCH: usize = 8;
        if found.len() < MIN_BATCH {
            return;
        }
        let started = self.measure_cache.timing.then(crate::time::Instant::now);
        let colors_from_text = self.text_engine.draws_colors_from_text();
        // The distinct texts to prepare, and which of them each block takes.
        let mut texts: Vec<(
            u64,
            Arc<AttributedText>,
            crate::AttachmentAlignments,
            crate::TextOptions,
        )> = Vec::new();
        let mut first: rustc_hash::FxHashMap<u64, usize> = rustc_hash::FxHashMap::default();
        let mut takes: Vec<(LayoutId, usize)> = Vec::with_capacity(found.len());
        for node in found {
            let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(node) else {
                continue;
            };
            if let Some(shared) = self.measure_cache.shared.get(
                cx.layout_hash,
                &cx.text,
                &cx.alignments,
                &cx.options,
                colors_from_text,
            ) {
                cx.prepared = Some(shared);
                self.measure_cache.record_prepared(node);
                continue;
            }
            // Equal as `SharedPrepared` matches them: colors aside when the
            // engine draws them from the text.
            let same = first.get(&cx.layout_hash).filter(|&&i| {
                let (_, text, alignments, options) = &texts[i];
                *alignments == cx.alignments
                    && *options == cx.options
                    && (Arc::ptr_eq(text, &cx.text)
                        || if colors_from_text {
                            text.same_but_colors(&cx.text)
                        } else {
                            **text == *cx.text
                        })
            });
            let i = match same {
                Some(&i) => i,
                None => {
                    first.entry(cx.layout_hash).or_insert(texts.len());
                    texts.push((
                        cx.layout_hash,
                        cx.text.clone(),
                        cx.alignments.clone(),
                        cx.options,
                    ));
                    texts.len() - 1
                }
            };
            takes.push((node, i));
        }
        if texts.is_empty() {
            return;
        }
        let requests: Vec<_> = texts
            .iter()
            .map(|(_, text, alignments, options)| crate::PrepareRequest {
                text,
                alignments,
                options,
            })
            .collect();
        let prepared = self.text_engine.prepare_batch(&requests);
        debug_assert_eq!(
            prepared.len(),
            requests.len(),
            "prepare_batch must return one prepared text per request"
        );
        drop(requests);
        self.measure_cache.prepares += prepared.len() as u64;
        let prepared: Vec<Rc<M::Prepared>> = prepared
            .into_iter()
            .zip(&texts)
            .map(|(prepared, (key, text, alignments, options))| {
                let prepared = Rc::new(prepared);
                self.measure_cache
                    .shared
                    .insert(*key, text, alignments, options, &prepared);
                prepared
            })
            .collect();
        for (node, i) in takes {
            if let Some(LeafContext::Text(t)) = self.layout.get_node_context_mut(node) {
                t.prepared = Some(prepared[i].clone());
                self.measure_cache.record_prepared(node);
            }
        }
        if let Some(started) = started {
            self.measure_cache.typeset += started.elapsed();
        }
    }

    /// Lays out the tree under `root` within `available`.
    pub(super) fn layout_root(&mut self, root: LayoutId, available: taffy::Size<AvailableSpace>) {
        if self.text_engine.prepares_in_batches() {
            self.prepare_new_texts(&[root]);
        }
        let measure = leaf_measure(&self.text_engine, &mut self.measure_cache);
        self.layout
            .compute_layout_with_measure(root, available, measure);
    }

    /// Lays out the tree under `root` within `available` at definite `width`.
    pub(super) fn layout_root_with_width(
        &mut self,
        root: LayoutId,
        width: f32,
        available: taffy::Size<AvailableSpace>,
    ) {
        if self.text_engine.prepares_in_batches() {
            self.prepare_new_texts(&[root]);
        }
        let measure = leaf_measure(&self.text_engine, &mut self.measure_cache);
        self.layout
            .compute_layout_with_width(root, width, available, measure);
    }

    /// Lays out the relayout boundaries a change inside made dirty
    /// (`LayoutTree::relayout_boundaries`), returning those laid out on
    /// their own: their subtrees' frames are new.
    pub(super) fn relayout_boundaries(&mut self) -> Vec<Key> {
        if self.text_engine.prepares_in_batches() && !self.layout.dirty_boundaries().is_empty() {
            let roots = self.layout.dirty_boundaries().to_vec();
            self.prepare_new_texts(&roots);
        }
        let measure = leaf_measure(&self.text_engine, &mut self.measure_cache);
        self.layout.relayout_boundaries(measure)
    }

    /// Whether `key` is out of the layout: `display: none` on it or on a
    /// view above it, across layout roots. Taffy gives a hidden subtree no
    /// size, and a layout root in it (a page of a stack in a hidden tab) is
    /// laid out at that size of none.
    pub(super) fn displays_none(&self, key: Key) -> bool {
        let mut k = key;
        while k != NO_KEY {
            let n = &self.nodes[k as usize];
            if let Some(layout) = n.layout
                && self.layout.displays_none(layout)
            {
                return true;
            }
            k = n.parent;
        }
        false
    }

    #[inline]
    pub(super) fn queue_text(&mut self, key: Key) {
        let node = &mut self.nodes[key as usize];
        // Only text blocks mount as text. An input shares their measuring
        // (`leaf_context`), so a resize may hold and release one too, but
        // its platform view draws its own value: a text layer would paint
        // it twice (#5971).
        if node.kind != Kind::Text {
            return;
        }
        if !node.text_queued {
            node.text_queued = true;
            self.pending_text.push(key);
        }
    }

    /// Makes the final layout of every queued text block whose content or
    /// box changed, and emits it.
    pub(super) fn flush_text(&mut self) {
        let mut pending = std::mem::take(&mut self.pending_text);
        self.flush_texts(&pending, true);
        // The texts in attachments that took another size above
        // (`fit_attachments`) were queued meanwhile: they make their final
        // layouts in the next round, with the blocks around them.
        pending.clear();
        pending.append(&mut self.pending_text);
        self.pending_text = pending;
    }

    /// Source reading can need final text geometry before a list issues its
    /// correction. The normal flush reuses this same layout and still drains
    /// the ordinary queue after frames and overlays have been placed.
    pub(super) fn flush_texts(&mut self, pending: &[Key], dequeue: bool) {
        // Attachment views to place: (block, its final layout, content box).
        let mut placements: Vec<(Key, TextLayout, Bounds<Points>)> = Vec::new();
        for &key in pending {
            let Some(node) = self.nodes.get_mut(key as usize) else {
                continue;
            };
            if dequeue {
                node.text_queued = false;
            }
            let align_vertical = node.text_style.align_vertical.unwrap_or_default();
            let report_lines = node.events.contains(EventKind::TextLayout);
            // Shrinking stops at a tenth: smaller is unreadable anyway.
            let paragraph = node.rare().paragraph;
            let fit = paragraph.fit.then_some(paragraph.min_font_scale.max(0.1));
            let (id, created, Some(layout)) = (node.id, node.created, node.layout) else {
                continue;
            };
            if !created {
                continue;
            }
            if let Some(commit) = self.measure_cache.resizing
                && let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout)
                && cx.near_screen != commit
                && cx
                    .laid_out
                    .as_ref()
                    .is_some_and(|l| Arc::ptr_eq(&l.text, &cx.text))
            {
                cx.held = true;
                continue;
            }
            // Whatever Taffy keeps for it (`emit_frames_in`).
            let hidden = self.displays_none(key);
            let mut content = if hidden {
                Bounds::default()
            } else {
                content_box(&self.rounded_layout(layout))
            };
            // The box Taffy measured its lines in, before it was rounded to
            // device pixels (none on a grid, whose Cells hold whole
            // characters).
            let ratio = self.frame_ratio().width;
            let on_grid = self.layout.grid().is_some();
            let unrounded = (!hidden && !on_grid)
                .then(|| content_box(self.layout.unrounded_layout(layout)).size);
            let measured_width = unrounded.map(|size| snap_to_pixel(size.width, ratio));
            // Attachments that take another size in this box's width build
            // the text again: it is laid out with them in another round.
            if !hidden
                && !self.nodes[key as usize].rare().attached.is_empty()
                && self.fit_attachments(key, content.size.width.0)
            {
                continue;
            }
            let engine = &self.text_engine;
            let cache = &mut self.measure_cache;
            let Some(LeafContext::Text(cx)) = self.layout.get_node_context_mut(layout) else {
                continue;
            };
            cx.content_box = content;
            // The width its text was last laid out at. Out of the layout
            // (`display: none`, below) it was laid out at none: shown again,
            // it takes a width, which continues no burst of widths.
            let last_width = cx
                .laid_out
                .as_ref()
                .filter(|l| Arc::ptr_eq(&l.text, &cx.text) && l.content != Bounds::default())
                .map(|l| l.content.size.width);
            'text: {
                let no_wrap = cx.text.no_wrap;
                let typeset = |rounded: Points| {
                    let rounded = if on_grid {
                        rounded
                    } else {
                        snap_to_pixel(rounded, ratio)
                    };
                    match measured_width {
                        Some(measured) if !no_wrap => typeset_width(rounded, measured, ratio),
                        _ => rounded,
                    }
                };
                if hidden {
                    // Out of the layout (`display: none`). Its glyphs typeset
                    // in its zero box would still show where a platform does
                    // not clip text to its box (a browser), so it gets an
                    // empty layout; the text itself stays what it is.
                    if let Some((text, layout)) = cx.remount_metadata(content) {
                        cx.source_geometry = Some(SourceGeometry::default());
                        self.mount.push(MountItem::Text {
                            id,
                            text,
                            layout,
                            content,
                        });
                        break 'text;
                    }
                    if matches!(&cx.laid_out, Some(l) if l.content == content) {
                        cx.source_geometry = Some(SourceGeometry::default());
                        break 'text;
                    }
                    cache.prepares += 1;
                    let layout =
                        engine.layout(&engine.prepare(&AttributedText::default()), content.size);
                    cx.laid_out = Some(LaidText {
                        content,
                        layout: layout.clone(),
                        text: cx.text.clone(),
                        shared: None,
                    });
                    cx.metadata_changed = false;
                    cx.source_geometry = Some(SourceGeometry::default());
                    self.mount.push(MountItem::Text {
                        id,
                        text: cx.text.clone(),
                        layout,
                        content,
                    });
                    break 'text;
                }
                if cx.text.no_wrap {
                    // One line at its natural width, past the box if need be.
                    content.size.width = content
                        .size
                        .width
                        .max(measure_text(engine, cache, cx, None).width);
                }
                if align_vertical > Percentage(0.0) {
                    // Text shorter than its box: moved down within it.
                    let height =
                        measure_text(engine, cache, cx, Some(typeset(content.size.width).0)).height;
                    if height < content.size.height {
                        content.origin.y += align_vertical.of(content.size.height - height);
                        content.size.height = height;
                    }
                }
                let mut narrowed = false;
                if cx.pretty.is_some() && fit.is_none() {
                    // Lines broken narrower than the width they are typeset at
                    // in the box, where they go in it as the text is aligned.
                    let full = typeset(content.size.width);
                    let width = pretty_width(engine, cache, cx, full);
                    if width < full {
                        let spare = (content.size.width - width).max(Points::ZERO);
                        content.origin.x += match cx.text.align {
                            TextAlign::Center => spare * 0.5,
                            TextAlign::Right => spare,
                            TextAlign::Auto if cx.text.rtl => spare,
                            _ => Points::ZERO,
                        };
                        content.size.width = width;
                        narrowed = true;
                    }
                }
                // Narrowed lines are typeset at the width they were broken at:
                // within a pixel of the box Taffy measured, `typeset_width` would
                // take that width back and put the last line's word back up.
                let typeset = |rounded: Points| if narrowed { rounded } else { typeset(rounded) };
                if let Some((text, layout)) = cx.remount_metadata(content) {
                    refresh_source_geometry(engine, cx);
                    self.mount.push(MountItem::Text {
                        id,
                        text,
                        layout,
                        content,
                    });
                    break 'text;
                }
                let size = content.size;
                if let Some(min) = fit {
                    // Shrunk to fit: its own text, laid out on its own.
                    if matches!(&cx.laid_out, Some(l) if l.content == content) {
                        refresh_source_geometry(engine, cx);
                        break 'text;
                    }
                    let fit_size = Size::new(
                        if on_grid {
                            size.width
                        } else {
                            snap_to_pixel(size.width, ratio)
                        },
                        size.height,
                    );
                    let trials = std::cell::Cell::new(0);
                    let text = Arc::new(fitted(
                        engine,
                        &cx.text,
                        &cx.alignments,
                        &cx.options,
                        fit_size,
                        min,
                        &trials,
                    ));
                    cache.prepares += trials.get() + 1;
                    let prepared = engine.prepare_with(&text, &cx.alignments, &cx.options);
                    let text_layout = engine.layout(&prepared, fit_size);
                    commit_text(
                        engine,
                        &self.geometry_engine,
                        &mut self.geometries,
                        &mut self.events,
                        &mut self.mount,
                        &mut placements,
                        cx,
                        key,
                        id,
                        content,
                        text,
                        text_layout,
                        report_lines,
                        None,
                    );
                    break 'text;
                }
                // Whether its lines are taller than the box is asked of the box
                // before rounding: rounding its edges to device pixels can take
                // most of a pixel off a box as tall as its lines.
                let box_height = unrounded.map_or(size.height, |u| size.height.max(u.height));
                if let Some(lines) =
                    lines_in_box(engine, cache, cx, typeset(size.width), box_height)
                {
                    // A box shorter than its lines (a fixed height, no or a
                    // larger `numberOfLines`): the lines that fit, the last one
                    // cut as the text says (an ellipsis by default, `text-clip`
                    // none), as CoreText does in a frame. Laid out on its own,
                    // as a fitted text.
                    if matches!(&cx.laid_out, Some(l) if l.content == content && l.text.max_lines == lines)
                    {
                        refresh_source_geometry(engine, cx);
                        break 'text;
                    }
                    let mut clamped = (*cx.text).clone();
                    clamped.max_lines = lines;
                    let text = Arc::new(clamped);
                    cache.prepares += 1;
                    let prepared = engine.prepare_with(&text, &cx.alignments, &cx.options);
                    let text_layout =
                        engine.layout(&prepared, Size::new(typeset(size.width), size.height));
                    commit_text(
                        engine,
                        &self.geometry_engine,
                        &mut self.geometries,
                        &mut self.events,
                        &mut self.mount,
                        &mut placements,
                        cx,
                        key,
                        id,
                        content,
                        text,
                        text_layout,
                        report_lines,
                        None,
                    );
                    break 'text;
                }
                // Its lines are reported when they are new to this text: a
                // layout kept from before was reported when it was made, and a
                // layout shared with another text is new to this one.
                let (text_layout, typeset_again, shared_key) = match &cx.laid_out {
                    Some(l) if l.content == content => {
                        refresh_source_geometry(engine, cx);
                        break 'text;
                    }
                    // Only moved (padding, vertical alignment): the same layout.
                    Some(l) if l.content.size == size => (l.layout.clone(), false, l.shared),
                    // Another width with the same lines in the same places: what
                    // a window's resize does to most text, typeset for nothing.
                    Some(l) if keeps_lines(cx, l, size) => (l.layout.clone(), false, l.shared),
                    _ => {
                        // A box another text of the same content laid out
                        // before shows the same layout (`shares_layout`).
                        let box_size = Size::new(typeset(size.width), size.height);
                        let shareable = shares_layout(engine, cache, cx);
                        let shared = shareable
                            .then(|| {
                                cache.laid_out(cx.layout_hash, box_size, &cx.text, &cx.options)
                            })
                            .flatten();
                        let layout = match shared {
                            Some(layout) => layout,
                            None => {
                                let prepared = prepared_of(engine, cache, cx);
                                let layout = engine.layout(&prepared, box_size);
                                if shareable {
                                    cache.insert_laid(
                                        cx.layout_hash,
                                        box_size,
                                        &cx.text,
                                        &cx.options,
                                        layout.clone(),
                                    );
                                }
                                layout
                            }
                        };
                        (
                            layout,
                            true,
                            shareable.then_some((cx.layout_hash, box_size)),
                        )
                    }
                };
                let text = cx.text.clone();
                commit_text(
                    engine,
                    &self.geometry_engine,
                    &mut self.geometries,
                    &mut self.events,
                    &mut self.mount,
                    &mut placements,
                    cx,
                    key,
                    id,
                    content,
                    text,
                    text_layout,
                    report_lines && typeset_again,
                    shared_key,
                );
            }
            // Release the platform typesetting state (CTFramesetter, PangoLayout,
            // IDWriteTextLayout) once final layout is produced. Live window
            // resizes keep it until `set_resizing(false)` to avoid re-preparing
            // near-screen text on every drag frame. So does a text laid out at
            // another width, whatever changed it: the next width of the burst
            // re-breaks its lines from that state (`take_text_kept`).
            if cache.resizing.is_none() {
                let reflowed = !hidden
                    && cx.prepared.is_some()
                    && last_width.is_some_and(|width| {
                        cx.laid_out
                            .as_ref()
                            .is_some_and(|l| l.content.size.width != width)
                    });
                if reflowed {
                    cache.kept_by_commit = true;
                    if !std::mem::replace(&mut cx.kept, true) {
                        cache.kept.push(layout);
                    }
                } else if !cx.kept {
                    cx.prepared = None;
                }
            }
        }
        // Also release `prepared` for any text or input node that was measured
        // during this commit without entering `pending_text` (e.g. inputs,
        // uncreated nodes, or text whose frame stayed unchanged).
        if dequeue
            && self.measure_cache.resizing.is_none()
            && !self.measure_cache.prepared_layouts.is_empty()
        {
            let mut prepared = std::mem::take(&mut self.measure_cache.prepared_layouts);
            for layout in prepared.drain(..) {
                if let Some(LeafContext::Text(cx)) = self.layout.try_get_node_context_mut(layout)
                    && !cx.kept
                {
                    cx.prepared = None;
                }
            }
            if prepared.capacity() > MeasureCache::<M::Prepared>::PREPARED_SCRATCH_CAP {
                prepared.shrink_to(MeasureCache::<M::Prepared>::PREPARED_SCRATCH_CAP);
            }
            self.measure_cache.prepared_layouts = prepared;
        }
        for (key, layout, content) in placements {
            self.place_attachments(key, &layout, content);
        }
    }

    /// Moves the views of text block `key`'s attachments onto their
    /// placeholders in `layout` (content box `content`); cut off ones out
    /// of sight.
    pub(super) fn place_attachments(
        &mut self,
        key: Key,
        layout: &TextLayout,
        content: Bounds<Points>,
    ) {
        let mut points = self.text_engine.attachments(layout);
        if let Some(l) = self.nodes[key as usize].layout {
            // Padding of spans is no view's.
            let cx = self.text_cx(l);
            if !cx.spacers.is_empty() {
                let mut indices = cx.text.attachments.iter().map(|a| a.index);
                points.retain(|_| indices.next().is_none_or(|i| !cx.spacers.contains(&i)));
            }
        }
        let attached = self.nodes[key as usize]
            .rare
            .as_deref_mut()
            .map(|r| std::mem::take(&mut r.attached))
            .unwrap_or_default();
        for (i, &id) in attached.iter().enumerate() {
            let Ok(a) = self.key(id) else { continue };
            let Some(l) = self.nodes[a as usize].layout else {
                continue;
            };
            let size = self.rounded_layout(l).size;
            let (x, y) = match points.get(i).copied().flatten() {
                Some(p) => (content.origin.x.0 + p.x.0, content.origin.y.0 + p.y.0),
                // Far away, like unbound list cells.
                None => (-100_000.0, 0.0),
            };
            self.set_frame(a, rect(x, y, size.width, size.height));
        }
        self.nodes[key as usize].set_rare(attached, |r| &mut r.attached);
    }
}
