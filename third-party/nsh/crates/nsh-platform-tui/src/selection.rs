//! A surface's selection uses the core range model and the exact glyphs painted on Cells.

use std::time::{Duration, Instant};

use nsh_core::{
    Bounds, EventKind, NodeId, Point, Points,
    selection::{
        KeptRows, SelectionDocument, SelectionModel, SelectionTexts, expand_hit_frame, marker_of,
    },
};
use ratatui_core::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Modifier,
};

use crate::{
    CellSize, MouseButton, MouseInput, MouseKind,
    geometry::CellBounds,
    mount::Mounter,
    render::{Geometry, Hit},
    text::CellLayout,
};

/// What a selection reads of the last frame drawn: the surface's `area` and
/// Cell size, the views that take the pointer (`hits`), every view's Cells
/// (`geometry`) and the tree.
#[derive(Clone, Copy)]
pub(crate) struct Scene<'a> {
    pub(crate) area: Rect,
    pub(crate) cells: CellSize,
    pub(crate) hits: &'a [Hit],
    pub(crate) geometry: &'a [Geometry],
    pub(crate) tree: &'a Mounter,
}

#[derive(Default)]
pub(crate) struct Selection {
    root: Option<NodeId>,
    model: SelectionModel,
    occluders: Vec<Rect>,
    dragging: bool,
    taking: bool,
    start: Point<Points>,
    /// Where a drag last was, in points and in the terminal's Cells.
    point: Point<Points>,
    cell: Position,
    /// When a drag held past its scroll view's edge scrolls it again.
    next: Option<Instant>,
    /// The scroll moved under the drag: extend it at `point` once laid out again.
    follow: bool,
    /// The selectable view, selected text, ends and dragging state last
    /// reported to its `onSelectionChange` (kept when the selection clears).
    reported: Option<(NodeId, String, Option<Ends>, bool)>,
    /// The texts of the ends' virtual list rows, kept rendered while
    /// scrolled away (kept when the selection clears, to release them).
    kept: KeptRows,
}

/// A selection's ends as `SelectionModel::ends` gives them: each text's
/// node and the offset in it, which the core places in list items.
pub(crate) type Ends = [(u64, u32); 2];

/// An `onSelectionChange` due: the selectable view, the selected text,
/// where it starts, its ends, and whether a drag is active.
pub(crate) type Change = (NodeId, String, u32, Option<Ends>, bool);

/// How often a drag held past a scroll view's edge scrolls it, by as many
/// Cells as the pointer is past the edge.
const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(50);

struct Texts<'a> {
    tree: &'a Mounter,
    geometry: Vec<&'a Geometry>,
    /// The list marker beside each text (`selection::marker_of`).
    markers: Vec<Option<String>>,
    /// Every line the area shows, when it mounts only those in view.
    document: Option<SelectionDocument>,
}

impl<'a> Texts<'a> {
    fn new(tree: &'a Mounter, geometry: &'a [Geometry], root: NodeId) -> Self {
        let mut texts = Vec::new();
        let mut markers = Vec::new();
        // The last text left out (`selectable={false}`): maybe the marker
        // of the next.
        let mut chrome: Option<(String, Bounds<Points>)> = None;
        for g in geometry {
            if !crate::keyboard::contains(tree, root, g.id) {
                continue;
            }
            let Some(text) = tree
                .get(g.id)
                .filter(|view| view.text.is_some())
                .and_then(|view| view.text_content.as_ref())
            else {
                continue;
            };
            if text.selectable == Some(false) {
                if let Some(frame) = g.text_frame {
                    chrome = Some((text.text.to_string(), frame));
                }
                continue;
            }
            markers.push(
                g.text_frame
                    .and_then(|frame| marker_of(chrome.take().as_ref(), frame)),
            );
            texts.push(g);
        }
        Self {
            tree,
            geometry: texts,
            markers,
            document: tree
                .get(root)
                .and_then(|view| view.props.selection_document.clone()),
        }
    }

    fn layout(&self, i: usize) -> &CellLayout {
        self.tree
            .get(self.geometry[i].id)
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .0
            .downcast::<CellLayout>()
            .unwrap()
    }
}

impl SelectionTexts for Texts<'_> {
    fn len(&self) -> usize {
        self.geometry.len()
    }
    fn key(&self, i: usize) -> u64 {
        u64::from(self.geometry[i].id)
    }
    fn content(&self, i: usize) -> &str {
        &self
            .tree
            .get(self.geometry[i].id)
            .unwrap()
            .text_content
            .as_ref()
            .unwrap()
            .text
    }
    fn copied(&self, i: usize, range: std::ops::Range<u32>) -> String {
        self.tree
            .get(self.geometry[i].id)
            .unwrap()
            .text_content
            .as_ref()
            .unwrap()
            .copied_text(range)
    }
    fn frame(&self, i: usize) -> Bounds<Points> {
        self.geometry[i].text_frame.expect("text geometry")
    }
    fn hit_frame(&self, i: usize) -> Bounds<Points> {
        let frame = self.frame(i);
        let margins = self
            .tree
            .get(self.geometry[i].id)
            .map_or((Points::ZERO, Points::ZERO), |view| {
                view.props.selection_margins
            });
        expand_hit_frame(frame, margins)
    }
    fn marker(&self, i: usize) -> Option<&str> {
        self.markers[i].as_deref()
    }
    fn continues(&self, i: usize) -> bool {
        self.tree
            .get(self.geometry[i].id)
            .is_some_and(|view| view.props.continues_text)
    }
    fn document(&self) -> Option<SelectionDocument> {
        self.document.clone()
    }
    fn document_line(&self, i: usize) -> Option<u32> {
        self.tree.get(self.geometry[i].id)?.props.document_line
    }
    fn offset_at(&self, i: usize, point: Point<Points>) -> u32 {
        let point = point - self.frame(i).origin;
        let glyphs = &self.layout(i).glyphs;
        let row = glyphs
            .iter()
            .min_by(|(a, _), (b, _)| {
                let distance = |bounds: &Bounds<Points>| {
                    (point.y - bounds.bottom())
                        .max(Points::ZERO)
                        .max(bounds.top() - point.y)
                        .0
                };
                distance(a).total_cmp(&distance(b))
            })
            .map(|(bounds, _)| bounds.top());
        let mut end = 0;
        for (bounds, range) in glyphs
            .iter()
            .filter(|(bounds, _)| Some(bounds.top()) == row)
        {
            if range.is_empty() {
                continue;
            }
            if point.x <= bounds.left() + bounds.size.width / 2.0 {
                return range.start;
            }
            end = range.end;
        }
        end
    }
}

impl Selection {
    /// A selection area holds the pointer's last selection.
    pub(crate) fn is_active(&self) -> bool {
        self.root.is_some()
    }

    /// Whether the active page selection covers a non-empty text range.
    pub(crate) fn has_selection(&self) -> bool {
        self.root.is_some() && !self.model.is_empty()
    }

    /// `ref.clearSelection()` on view `id`: clears the selection when its
    /// selectable view is `id`, inside it or around it.
    pub(crate) fn clear_in(&mut self, tree: &Mounter, id: NodeId) {
        if self
            .root
            .is_some_and(|root| tree.within(root, id) || tree.within(id, root))
        {
            self.clear();
        }
    }

    /// `ref.selectAll()` on view `id`: selects every text of the outermost
    /// selectable view `id` is or is inside, as Ctrl+A does. `geometry` is
    /// the last frame's.
    pub(crate) fn select_in(&mut self, tree: &Mounter, geometry: &[Geometry], id: NodeId) {
        let mut root = None;
        let mut node = Some(id);
        while let Some(at) = node {
            let Some(view) = tree.get(at) else { break };
            if view.props.selectable_view {
                root = Some(at);
            }
            node = view.parent;
        }
        let Some(root) = root else { return };
        if self.root != Some(root) {
            self.clear();
            self.root = Some(root);
        }
        let texts = Texts::new(tree, geometry, root);
        if texts.is_empty() {
            self.clear();
            return;
        }
        self.model.texts_changed(&texts);
        self.model.select_all(&texts);
    }

    pub(crate) fn clear(&mut self) {
        *self = Self {
            reported: self.reported.take(),
            kept: std::mem::take(&mut self.kept),
            occluders: std::mem::take(&mut self.occluders),
            ..Self::default()
        };
    }

    /// The `onSelectionChange` events due since the last call: the selected
    /// text of the selectable view with the selection when it changed, and
    /// `""` for one that lost a non-empty selection (unless it is gone).
    /// `geometry` is the last frame's.
    pub(crate) fn changes(&mut self, tree: &Mounter, geometry: &[Geometry]) -> Vec<Change> {
        let mut out = Vec::new();
        let current = self.root.filter(|&root| {
            tree.get(root).is_some_and(|view| {
                view.props.selectable_view && view.events.contains(EventKind::SelectionChange)
            })
        });
        if let Some((id, text, _, _)) = &self.reported
            && Some(*id) != current
        {
            if !text.is_empty() && tree.get(*id).is_some() {
                out.push((*id, String::new(), 0, None, false));
            }
            self.reported = None;
        }
        if let Some(root) = current {
            let (text, start, ends, dragging) = if self.model.is_empty() {
                (String::new(), 0, None, false)
            } else {
                let texts = Texts::new(tree, geometry, root);
                let text = self.model.text(&texts);
                let dragging = !text.is_empty() && self.dragging && self.taking;
                (
                    text,
                    self.model.start_offset(&texts),
                    self.model.ends(&texts),
                    dragging,
                )
            };
            let last = self
                .reported
                .as_ref()
                .map_or(("", None, false), |(_, t, e, d)| (t.as_str(), *e, *d));
            if (text.as_str(), ends, dragging) != last {
                out.push((root, text.clone(), start, ends, dragging));
            }
            self.reported = Some((root, text, ends, dragging));
        }
        out
    }

    /// The nodes whose virtual list rows to keep rendered
    /// (`EngineControl::keep_rendered`) when they changed since the last
    /// call; none once the selection clears.
    pub(crate) fn kept_rows(&mut self) -> Option<Vec<NodeId>> {
        let nodes = self.kept.changed(&self.model)?;
        Some(nodes.into_iter().map(|n| n as NodeId).collect())
    }

    pub(crate) fn handle(&mut self, mouse: MouseInput, scene: Scene<'_>, clicks: u32) -> bool {
        let Scene {
            area,
            cells,
            hits,
            geometry,
            tree,
        } = scene;
        let scope = crate::navigation::focus_scope(tree);
        if self
            .root
            .is_some_and(|root| !crate::keyboard::contains(tree, scope, root))
        {
            self.clear();
        }
        let position = Position::new(mouse.column, mouse.row);
        let point = Point::new(
            cells.width() * (f32::from(mouse.column) - f32::from(area.x) + 0.5),
            cells.height() * (f32::from(mouse.row) - f32::from(area.y) + 0.5),
        );
        if self.dragging
            && matches!(
                mouse.kind,
                MouseKind::Move | MouseKind::Up(MouseButton::Left)
            )
        {
            self.point = point;
            self.cell = position;
            let delta = point - self.start;
            if !self.taking && delta.x.abs().max(delta.y.abs()) > nsh_core::input::PRESS_SLOP {
                self.taking = true;
            }
            if !self.taking {
                self.dragging = !matches!(mouse.kind, MouseKind::Up(_));
                return false;
            }
            if let Some(root) = self.root {
                let texts = Texts::new(tree, geometry, root);
                self.model.texts_changed(&texts);
                self.model.drag(&texts, point);
            }
            self.dragging = !matches!(mouse.kind, MouseKind::Up(_));
            return true;
        }
        if !matches!(mouse.kind, MouseKind::Down(MouseButton::Left)) {
            return false;
        }
        let hit = area
            .contains(position)
            .then(|| {
                hits.iter().rev().find(|hit| {
                    hit.area.contains(position) && crate::keyboard::contains(tree, scope, hit.node)
                })
            })
            .flatten();
        let mut root = None;
        if let Some(hit) = hit {
            let mut node = Some(hit.node);
            let mut excluded = false;
            while let Some(id) = node {
                let Some(view) = tree.get(id) else {
                    break;
                };
                if id == hit.node {
                    excluded = view
                        .text_content
                        .as_ref()
                        .is_some_and(|text| text.selectable == Some(false));
                    if view
                        .text_content
                        .as_ref()
                        .is_some_and(|text| text.is_selectable())
                    {
                        root = Some(id);
                    }
                }
                if view.props.selectable_view && !excluded {
                    root = Some(id);
                }
                node = if id == scope { None } else { view.parent };
            }
        }
        let Some(root) = root else {
            self.clear();
            return false;
        };
        if self.root != Some(root) {
            self.model.clear();
        }
        self.root = Some(root);
        let texts = Texts::new(tree, geometry, root);
        if texts.is_empty() {
            self.clear();
            return false;
        }
        self.model.texts_changed(&texts);
        self.model
            .press(&texts, point, clicks.max(1), mouse.modifiers.shift);
        self.dragging = true;
        self.start = point;
        self.point = point;
        self.cell = position;
        self.taking = hit.is_none_or(|hit| hit.target.is_none());
        self.taking
    }

    /// When a drag held past its scroll view's edge scrolls it next.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.next
    }

    /// Scrolls the nearest scroll view around the selection that a held drag
    /// is past the edge of, by whole Cells: the terminal reports no motion
    /// while the pointer rests, so the surface keeps scrolling on its own
    /// until the drag ends, comes back inside or the view can go no further.
    /// At the surface's own edge, where the pointer can go no further, the
    /// edge row or column counts as past it. `geometry` is the last frame's.
    pub(crate) fn autoscroll(
        &mut self,
        tree: &mut Mounter,
        area: Rect,
        cells: CellSize,
        geometry: &[Geometry],
    ) {
        let Some(root) = self.root.filter(|_| self.dragging && self.taking) else {
            self.next = None;
            return;
        };
        let now = Instant::now();
        if self.next.is_some_and(|due| due > now) {
            return;
        }
        self.next = None;
        let past = |cell: u16, start: u16, end: u16, first: u16, last: u16| -> i32 {
            let (cell, start, end) = (i32::from(cell), i32::from(start), i32::from(end));
            if cell < start {
                cell - start
            } else if cell >= end {
                cell - end + 1
            } else if cell == start && start == i32::from(first) {
                -1
            } else if cell == end - 1 && end == i32::from(last) {
                1
            } else {
                0
            }
        };
        let mut id = Some(root);
        while let Some(node) = id {
            let Some(view) = tree.get(node) else {
                break;
            };
            id = view.parent;
            let Some(scroll) = &view.scroll else {
                continue;
            };
            let Some(visible) = geometry.iter().find(|g| g.id == node).map(|g| g.visible) else {
                continue;
            };
            if visible.is_empty() {
                continue;
            }
            let (steps, cell, to) = if scroll.horizontal {
                let steps = past(
                    self.cell.x,
                    visible.x,
                    visible.right(),
                    area.x,
                    area.right(),
                );
                (steps, cells.width(), scroll.x)
            } else {
                let steps = past(
                    self.cell.y,
                    visible.y,
                    visible.bottom(),
                    area.y,
                    area.bottom(),
                );
                (steps, cells.height(), scroll.y)
            };
            if steps == 0 {
                continue;
            }
            let to = to + cell * steps as f32;
            if crate::keyboard::move_scroll(tree, node, to) != Points::ZERO {
                self.follow = true;
                self.next = Some(now + AUTOSCROLL_INTERVAL);
                return;
            }
        }
    }

    pub(crate) fn key(
        &mut self,
        key: &str,
        modifiers: crate::Modifiers,
        tree: &Mounter,
        geometry: &[Geometry],
        clipboard: &dyn nsh_core::clipboard::ClipboardBackend,
    ) -> bool {
        let Some(root) = self.root else {
            return false;
        };
        if !crate::keyboard::contains(tree, crate::navigation::focus_scope(tree), root) {
            self.clear();
            return false;
        }
        let texts = Texts::new(tree, geometry, root);
        self.model.texts_changed(&texts);
        if key == "Escape" || (modifiers.ctrl && key == "g") {
            let had = !self.model.is_empty();
            self.clear();
            return had;
        }
        if ((modifiers.ctrl || modifiers.cmd) && key.eq_ignore_ascii_case("c"))
            || (modifiers.ctrl && key == "Insert")
            || (modifiers.alt && key == "w")
        {
            if self.model.is_empty() {
                return false;
            }
            // A selection of hidden characters only leaves the clipboard
            // as it is.
            let text = self.model.text(&texts);
            if !text.is_empty() {
                clipboard.set_text(Some(text));
            }
            return true;
        }
        if (modifiers.ctrl || modifiers.cmd) && key.eq_ignore_ascii_case("a") {
            self.model.select_all(&texts);
            return true;
        }
        // Any other key ends the selection and then acts as usual.
        self.clear();
        false
    }

    /// Runs before app shortcuts for a non-empty page selection:
    /// - bare Ctrl+C always copies (beating app-level `ctrl+c` interrupt),
    /// - Escape / Ctrl+G clears the selection when an input without its own
    ///   selection holds focus,
    /// - other Copy aliases (Ctrl+Shift+C, Cmd+C, Ctrl+Insert, Alt+W) are left
    ///   intact so explicit app shortcuts run first and `copy_key` copies if
    ///   none match,
    /// - any other key clears the selection while editing so bursts such as
    ///   Ctrl+A -> Ctrl+C reach the editor cleanly.
    pub(crate) fn pre_shortcut_key(
        &mut self,
        key: &str,
        modifiers: crate::Modifiers,
        editing: bool,
        tree: &Mounter,
        geometry: &[Geometry],
        clipboard: &dyn nsh_core::clipboard::ClipboardBackend,
    ) -> bool {
        if !self.has_selection() {
            return false;
        }
        if is_bare_ctrl_c(key, modifiers) || (editing && is_cancel_key(key, modifiers)) {
            return self.key(key, modifiers, tree, geometry, clipboard);
        }
        if editing && !is_copy_key(key, modifiers) {
            self.clear();
        }
        false
    }

    /// Copies a still-active page selection on any Copy alias after explicit
    /// app shortcuts have had a chance to handle the keystroke.
    pub(crate) fn copy_key(
        &mut self,
        key: &str,
        modifiers: crate::Modifiers,
        tree: &Mounter,
        geometry: &[Geometry],
        clipboard: &dyn nsh_core::clipboard::ClipboardBackend,
    ) -> bool {
        self.has_selection()
            && is_copy_key(key, modifiers)
            && self.key(key, modifiers, tree, geometry, clipboard)
    }

    pub(crate) fn draw(&mut self, scene: Scene<'_>, buffer: &mut Buffer) {
        let Scene {
            area,
            cells,
            hits,
            geometry,
            tree,
        } = scene;
        let Some(root) = self.root else {
            return;
        };
        if !crate::keyboard::contains(tree, crate::navigation::focus_scope(tree), root) {
            self.clear();
            return;
        }
        let texts = Texts::new(tree, geometry, root);
        self.model.texts_changed(&texts);
        if std::mem::take(&mut self.follow) {
            self.model.drag(&texts, self.point);
        }
        for (i, range) in self.model.ranges(&texts) {
            let geometry = texts.geometry[i];
            let visible = geometry.visible.intersection(buffer.area);
            if visible.is_empty() {
                continue;
            }
            self.occluders.clear();
            let mut hit_area = None;
            for hit in hits.iter().rev() {
                if !hit.area.intersects(visible) {
                    continue;
                }
                if hit.node == geometry.id {
                    hit_area = Some(hit.area);
                    break;
                }
                if hit.area.intersection(visible) == visible {
                    break;
                }
                self.occluders.push(hit.area);
            }
            let Some(hit_area) = hit_area else {
                continue;
            };
            let visible = visible.intersection(hit_area);
            if visible.is_empty() {
                continue;
            }

            let origin = texts.frame(i).origin;
            let glyphs = &texts.layout(i).glyphs;
            let start = glyphs.partition_point(|(_, glyph)| glyph.end <= range.start);
            for (bounds, glyph) in &glyphs[start..] {
                if glyph.start >= range.end {
                    break;
                }
                let rect = CellBounds::new(
                    Bounds::new(origin + bounds.origin, bounds.size),
                    cells,
                    area,
                )
                .clipped(visible);
                for y in rect.y..rect.bottom() {
                    for x in rect.x..rect.right() {
                        let pos = Position::new(x, y);
                        if !self.occluders.iter().any(|area| area.contains(pos)) {
                            buffer[(x, y)].set_style(
                                ratatui_core::style::Style::default()
                                    .add_modifier(Modifier::REVERSED),
                            );
                        }
                    }
                }
            }
        }
    }
}

fn is_bare_ctrl_c(key: &str, modifiers: crate::Modifiers) -> bool {
    modifiers.ctrl
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.cmd
        && key.eq_ignore_ascii_case("c")
}

fn is_cancel_key(key: &str, modifiers: crate::Modifiers) -> bool {
    key == "Escape"
        || (modifiers.ctrl && !modifiers.shift && !modifiers.alt && !modifiers.cmd && key == "g")
}

fn is_copy_key(key: &str, modifiers: crate::Modifiers) -> bool {
    (((modifiers.ctrl && !modifiers.cmd) || (modifiers.cmd && !modifiers.ctrl))
        && !modifiers.alt
        && key.eq_ignore_ascii_case("c"))
        || (modifiers.ctrl
            && !modifiers.shift
            && !modifiers.alt
            && !modifiers.cmd
            && key == "Insert")
        || (modifiers.alt && !modifiers.ctrl && !modifiers.shift && !modifiers.cmd && key == "w")
}
