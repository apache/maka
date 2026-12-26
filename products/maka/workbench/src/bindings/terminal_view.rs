/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! Native `nsh-core::Canvas` terminal grid renderer over `TerminalGrid` (`alacritty_terminal`).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use super::{
    terminal_grid::TerminalGrid,
    terminal_keys,
    terminal_paint::{self, Metrics, RowHighlight, RowPaint, ThemeColors},
    terminal_query::{
        self, GridPos, GridSelection, SearchMatch, SelectionMode, TerminalLink, TerminalLinkKind,
    },
    terminal_rows::{self, Drawn},
};
use maka_plugin_core::terminal::{
    MouseEncoding, MouseTracking, TerminalSize, display::CursorShape,
};
use nsh_base::TerminalPalette;
use nsh_core::{
    AutoCapitalize, Cursor, PasteBehavior, PasteEvent, PointerEvents, TouchEvent, TouchPhase,
    element::{
        Arg, JsHost, JsIn, JsOwned, JsValue, PropError, Ret, TsTypes, on_key_with, pixel_ratio,
        set_timeout,
    },
    keymap::{Modifiers, When},
    platform::Os,
    prelude::*,
};

const SCROLLBAR_HIT_WIDTH: f32 = 14.0;
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
const SCROLLBAR_INSET_Y: f32 = 4.0;
const DOUBLE_CLICK_MS: u128 = 360;

#[derive(Clone, Debug)]
pub(super) struct Grid(Instance<TerminalGrid>);

impl PartialEq for Grid {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl JsValue for Grid {
    fn ts_type(types: &mut TsTypes) -> String {
        <Instance<TerminalGrid> as Arg>::ts_type(types)
    }
    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        <Instance<TerminalGrid> as Arg>::from_js(value).map(Self)
    }
    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        <Instance<TerminalGrid> as Ret>::into_js(self.0.clone(), host)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub(super) enum TerminalMouseAction {
    Press,
    Release,
    Move,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub(super) enum TerminalMouseButton {
    Left,
    Middle,
    Right,
}

impl TerminalMouseButton {
    fn from_button(button: MouseButton) -> Option<Self> {
        match button {
            MouseButton::Left => Some(Self::Left),
            MouseButton::Middle => Some(Self::Middle),
            MouseButton::Right => Some(Self::Right),
            MouseButton::Back | MouseButton::Forward => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub(super) struct TerminalMouseInput {
    pub action: TerminalMouseAction,
    pub button: Option<TerminalMouseButton>,
    pub col: u32,
    pub row: u32,
    pub modifiers: Modifiers,
}

#[derive(Debug, Clone, PartialEq, JsObject)]
pub(super) struct TerminalLinkInput {
    pub kind: TerminalLinkKind,
    pub target: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, JsObject)]
pub(super) struct TerminalContextMenuEvent {
    pub x: f64,
    pub y: f64,
    pub has_selection: bool,
    pub selected_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub(super) struct TerminalScrollState {
    pub offset: u32,
    pub history: u32,
    pub has_new_output: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub(super) struct TerminalSearchState {
    pub count: u32,
    pub current: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Props)]
pub(super) struct TerminalViewProps {
    pub grid: Prop<Option<Grid>>,
    pub read_only: Prop<bool>,
    pub powershell_quoting: Prop<bool>,
    pub palette: Prop<TerminalPalette>,
    pub accessibility_label: Prop<SharedString>,
    #[prop(default)]
    pub accent: Prop<Option<SharedString>>,
    #[prop(default)]
    pub font_family: Prop<Option<SharedString>>,
    #[prop(default)]
    pub font_size: Prop<Option<f64>>,
    #[prop(default)]
    pub line_height: Prop<Option<f64>>,
    #[prop(default)]
    pub padding_x: Prop<Option<f64>>,
    #[prop(default)]
    pub padding_y: Prop<Option<f64>>,
    #[prop(default)]
    pub option_as_alt: Prop<Option<bool>>,
    #[prop(default)]
    pub search_query: Prop<Option<SharedString>>,
    #[prop(default)]
    pub find_active: Prop<Option<bool>>,
}

#[derive(Clone, Debug, PartialEq, Event)]
pub(super) enum TerminalViewEvent {
    #[args(data)]
    Data(SharedString),
    #[args(text)]
    Paste(String),
    #[args(event)]
    Mouse(TerminalMouseInput),
    #[args(cols, rows)]
    Resize(u32, u32),
    #[args(event)]
    OpenLink(TerminalLinkInput),
    #[args(event)]
    ContextMenu(TerminalContextMenuEvent),
    #[args(event)]
    ScrollChange(TerminalScrollState),
    #[args(event)]
    SearchChange(TerminalSearchState),
    #[args(active)]
    FileDrag(bool),
    Focus,
    Blur,
}

#[derive(Clone, PartialEq)]
struct RowSlot {
    id: u64,
    at: Signal<i64>,
    paint: Signal<Rc<RowPaint>>,
}

#[derive(Clone, Copy, PartialEq)]
enum DragMode {
    Select,
    Report(TerminalMouseButton),
    Scrollbar { grab_offset: f32, thumb_h: f32 },
}

#[derive(Clone, Copy)]
struct ClickState {
    at: Instant,
    line: usize,
    col: u16,
    count: u8,
}

#[derive(Clone)]
struct TerminalController {
    owner: Owner,
    grid: Grid,
    cx: Scope<TerminalViewEvent>,
    read_only: Prop<bool>,
    powershell_quoting: Prop<bool>,
    sink: ElementRef,
    focused: Signal<bool>,
    rev: Signal<u64>,
    metrics: Memo<Metrics>,
    theme: Memo<ThemeColors>,
    pad: Memo<(f32, f32)>,
    find_active: Memo<bool>,
    view_size: Rc<Cell<(f32, f32)>>,
    view_h: Signal<f32>,
    cols: Signal<u16>,
    rows: Signal<u16>,
    top: Signal<i64>,
    slots: Signal<Vec<RowSlot>>,
    slot_pool: Rc<RefCell<Vec<RowSlot>>>,
    next_slot_id: Rc<Cell<u64>>,
    prev_drawn: Rc<RefCell<Vec<Drawn>>>,
    scroll_offset: Signal<usize>,
    history_lines: Signal<usize>,
    has_new_output: Signal<bool>,
    last_history_seen: Rc<Cell<usize>>,
    last_grid_rev: Rc<Cell<u64>>,
    selection: Signal<Option<GridSelection>>,
    selection_origin: Rc<Cell<Option<(GridPos, GridPos)>>>,
    matches: Rc<RefCell<Vec<SearchMatch>>>,
    current_match: Signal<Option<usize>>,
    hovered_link: Signal<Option<TerminalLink>>,
    cursor_icon: Signal<Cursor>,
    scrollbar_hover: Signal<bool>,
    scrollbar_dragging: Signal<bool>,
    composition: Signal<Option<String>>,
    composing: Rc<Cell<bool>>,
    sink_sent: Rc<RefCell<String>>,
    sink_latest: Rc<RefCell<String>>,
    sink_resetting: Rc<Cell<bool>>,
    wheel_acc: Rc<Cell<f32>>,
    drag: Rc<Cell<Option<DragMode>>>,
    drag_pos: Rc<Cell<(f32, f32)>>,
    auto_scroll: Rc<Cell<Option<Spawned<()>>>>,
    last_click: Rc<RefCell<Option<ClickState>>>,
    last_mouse_report: Rc<Cell<Option<TerminalMouseInput>>>,
    last_scroll_emitted: Rc<Cell<Option<TerminalScrollState>>>,
    cursor_state: Signal<CursorVisual>,
}

#[derive(Clone, Debug, PartialEq)]
struct CursorVisual {
    col: u16,
    row: u16,
    visible: bool,
    shape: CursorShape,
    glyph: Option<String>,
    wide: bool,
    bold: bool,
}

impl Default for CursorVisual {
    fn default() -> Self {
        Self {
            col: 0,
            row: 0,
            visible: false,
            shape: CursorShape::Block,
            glyph: None,
            wide: false,
            bold: false,
        }
    }
}

impl TerminalController {
    fn emit_scroll_state(&self) {
        let state = TerminalScrollState {
            offset: self.scroll_offset.get_untracked() as u32,
            history: self.history_lines.get_untracked() as u32,
            has_new_output: self.has_new_output.get_untracked(),
        };
        if self.last_scroll_emitted.get() != Some(state) {
            self.last_scroll_emitted.set(Some(state));
            self.cx.emit(TerminalViewEvent::ScrollChange(state));
        }
    }

    fn send_data(&self, data: &str) {
        if self.read_only.get_untracked() || data.is_empty() {
            return;
        }
        self.clear_selection();
        if self.scroll_offset.get_untracked() > 0 {
            self.scroll_to_bottom();
        }
        self.cx
            .emit(TerminalViewEvent::Data(SharedString::from(data.to_owned())));
    }

    fn send_paste(&self, raw: &str) {
        if self.read_only.get_untracked() {
            return;
        }
        let mut stripped = raw.to_owned();
        while stripped.contains("\x1b[200~") || stripped.contains("\x1b[201~") {
            stripped = stripped.replace("\x1b[200~", "").replace("\x1b[201~", "");
        }
        let normalized = stripped.replace("\r\n", "\r").replace('\n', "\r");
        let cleaned: String = normalized
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
            .collect();
        if cleaned.is_empty() {
            return;
        }
        self.clear_selection();
        if self.scroll_offset.get_untracked() > 0 {
            self.scroll_to_bottom();
        }
        self.cx.emit(TerminalViewEvent::Paste(cleaned));
    }

    fn scroll_by(&self, delta_lines: isize) {
        let history = self.history_lines.get_untracked();
        if history == 0 {
            return;
        }
        let cur = self.scroll_offset.get_untracked() as isize;
        // Positive delta scrolls down (toward offset 0); negative scrolls up (into history).
        let next = (cur - delta_lines).clamp(0, history as isize) as usize;
        if next != cur as usize {
            self.scroll_offset.set(next);
            if next == 0 {
                self.has_new_output.set(false);
            }
            self.rebuild_rows();
            self.emit_scroll_state();
        }
    }

    fn scroll_to_offset(&self, offset: usize) {
        let history = self.history_lines.get_untracked();
        let next = offset.min(history);
        if next != self.scroll_offset.get_untracked() {
            self.scroll_offset.set(next);
            if next == 0 {
                self.has_new_output.set(false);
            }
            self.rebuild_rows();
            self.emit_scroll_state();
        }
    }

    fn scroll_to_bottom(&self) {
        if self.scroll_offset.get_untracked() != 0 || self.has_new_output.get_untracked() {
            self.scroll_offset.set(0);
            self.has_new_output.set(false);
            self.rebuild_rows();
            self.emit_scroll_state();
        }
    }

    fn scroll_to_top(&self) {
        let history = self.history_lines.get_untracked();
        self.scroll_to_offset(history);
    }

    fn visible_rows_for(&self, grid_rows: u16) -> usize {
        let vh = self.view_h.get_untracked();
        let (_, py_) = self.pad.get_untracked();
        let lh = self.metrics.get_untracked().line_h;
        let inner_h = vh - py_ * 2.0;
        if inner_h <= 0.0 || lh <= 0.0 {
            return usize::from(grid_rows).max(1);
        }
        let fit_rows = (inner_h / lh).floor().max(1.0) as usize;
        usize::from(grid_rows).min(fit_rows).max(1)
    }

    fn scroll_bounds_for(&self, view: maka_process::terminal::display::View<'_>) -> (usize, usize) {
        let rows = view.size().rows();
        let vis = self.visible_rows_for(rows);
        let needed = (usize::from(view.cursor().y) + 1).min(usize::from(rows));
        let extra = needed.saturating_sub(vis);
        (view.history_size() + extra, vis)
    }

    fn scroll_to_abs_line(&self, abs_line: usize) {
        let (max_scroll, vis_rows) = self.grid.0.with(|g| self.scroll_bounds_for(g.view()));
        let target_top = abs_line.saturating_sub(vis_rows / 3).min(max_scroll);
        let offset = max_scroll.saturating_sub(target_top);
        self.scroll_to_offset(offset);
    }

    fn jump_prompt(&self, up: bool) -> bool {
        let (max_scroll, current_top, target) = self.grid.0.with(|g| {
            let (max_scroll, _) = self.scroll_bounds_for(g.view());
            let cur_offset = self.scroll_offset.get_untracked().min(max_scroll);
            let cur_top = max_scroll.saturating_sub(cur_offset);
            let prompts = g.prompt_lines();
            let found = if up {
                prompts.iter().rev().copied().find(|&l| l < cur_top)
            } else {
                prompts.iter().copied().find(|&l| l > cur_top)
            };
            (max_scroll, cur_top, found)
        });
        match target {
            Some(line) => {
                let next_offset = max_scroll.saturating_sub(line.min(max_scroll));
                self.scroll_to_offset(next_offset);
                true
            }
            None if !up && current_top < max_scroll => {
                self.scroll_to_bottom();
                true
            }
            None => false,
        }
    }

    fn refresh_search(&self, query: &str, jump_to_nearest: bool) {
        let found = self
            .grid
            .0
            .with(|g| terminal_query::search_grid(g.view(), query, false));
        let count = found.len();
        let next_current = if count == 0 {
            None
        } else if jump_to_nearest {
            let (max_scroll, vis_rows) = self.grid.0.with(|g| self.scroll_bounds_for(g.view()));
            let cur_top =
                max_scroll.saturating_sub(self.scroll_offset.get_untracked().min(max_scroll));
            let cur_bottom = cur_top + vis_rows;
            found
                .iter()
                .rposition(|m| m.end.line >= cur_top && m.start.line < cur_bottom)
                .or_else(|| Some(count - 1))
        } else {
            self.current_match
                .get_untracked()
                .map(|i| i.min(count - 1))
                .or(Some(count - 1))
        };
        *self.matches.borrow_mut() = found;
        self.current_match.set(next_current);
        if jump_to_nearest
            && let Some(idx) = next_current
            && let Some(m) = self.matches.borrow().get(idx)
        {
            self.scroll_to_abs_line(m.start.line);
        }
        self.cx
            .emit(TerminalViewEvent::SearchChange(TerminalSearchState {
                count: count as u32,
                current: next_current.map_or(0, |i| i as u32),
            }));
        self.rebuild_rows();
    }

    fn step_match(&self, backwards: bool) {
        let len = self.matches.borrow().len();
        if len == 0 {
            return;
        }
        let cur = self.current_match.get_untracked().unwrap_or(0);
        let next = if backwards {
            if cur == 0 { len - 1 } else { cur - 1 }
        } else {
            (cur + 1) % len
        };
        self.current_match.set(Some(next));
        if let Some(m) = self.matches.borrow().get(next) {
            self.scroll_to_abs_line(m.start.line);
        }
        self.cx
            .emit(TerminalViewEvent::SearchChange(TerminalSearchState {
                count: len as u32,
                current: next as u32,
            }));
        self.rebuild_rows();
    }

    fn rebuild_rows(&self) {
        let theme = self.theme.get_untracked();
        let selection = self.selection.get_untracked();
        let current_match = self.current_match.get_untracked();
        let hovered_link = self.hovered_link.get_untracked();
        let find_active = self.find_active.get_untracked();
        let matches_ref = self.matches.borrow();

        let (cols, vis_rows_u16, max_scroll, grid_rev, cursor_vis, drawn_rows) =
            self.grid.0.with(|g| {
                let view = g.view();
                let size = view.size();
                let cols = size.cols();
                let history = view.history_size();
                let (max_scroll, vis_rows) = self.scroll_bounds_for(view);
                let grid_rev = g.rev();

                // Preserve user's scroll position when reading scrollback as new lines arrive.
                let prev_hist = self.last_history_seen.replace(max_scroll);
                let prev_rev = self.last_grid_rev.replace(grid_rev);
                let mut offset = self.scroll_offset.get_untracked();
                if offset > 0 {
                    if max_scroll > prev_hist {
                        offset = (offset + (max_scroll - prev_hist)).min(max_scroll);
                        self.scroll_offset.set(offset);
                    } else if offset > max_scroll {
                        offset = max_scroll;
                        self.scroll_offset.set(offset);
                    }
                    if grid_rev != prev_rev && offset > 0 {
                        self.has_new_output.set(true);
                    }
                } else {
                    self.has_new_output.set(false);
                }

                let top_line = max_scroll.saturating_sub(offset.min(max_scroll));
                let hl = RowHighlight {
                    selection,
                    matches: &matches_ref,
                    current_match,
                    hovered_link: hovered_link.as_ref().map(|l| l.spans.as_slice()),
                    find_active,
                };

                let mut out = Vec::with_capacity(vis_rows);
                for r in 0..vis_rows {
                    let abs_line = top_line + r;
                    let paint = terminal_paint::build_row_paint(view, abs_line, &theme, &hl);
                    out.push(Drawn::new(Rc::new(paint)));
                }

                let cur = view.cursor();
                let shape = view.cursor_shape();
                let cursor_abs = history + usize::from(cur.y);
                let cursor_rel = cursor_abs
                    .checked_sub(top_line)
                    .filter(|&rel| rel < out.len());
                let visible = cur.visible
                    && offset == 0
                    && !self.read_only.get_untracked()
                    && cursor_rel.is_some();
                let cursor_row = cursor_rel.unwrap_or(0) as u16;
                let mut glyph = None;
                let mut wide = false;
                let mut bold = false;
                if visible && let Some(rel) = cursor_rel {
                    let row_paint = &out[rel].paint;
                    for run in &row_paint.texts {
                        if run.centred && run.col == cur.x {
                            glyph = Some(run.text.clone());
                            wide = run.cells == 2;
                            bold = run.bold;
                            break;
                        } else if !run.centred && cur.x >= run.col && cur.x < run.col + run.cells {
                            glyph = run
                                .text
                                .chars()
                                .nth(usize::from(cur.x - run.col))
                                .map(|c| c.to_string());
                            bold = run.bold;
                            break;
                        }
                    }
                }
                let cursor_vis = CursorVisual {
                    col: cur.x,
                    row: cursor_row,
                    visible,
                    shape,
                    glyph: glyph.filter(|s| !s.trim().is_empty()),
                    wide,
                    bold,
                };
                (cols, vis_rows as u16, max_scroll, grid_rev, cursor_vis, out)
            });
        drop(matches_ref);

        let _ = grid_rev;
        if self.cols.get_untracked() != cols {
            self.cols.set(cols);
        }
        if self.rows.get_untracked() != vis_rows_u16 {
            self.rows.set(vis_rows_u16);
        }
        if self.history_lines.get_untracked() != max_scroll {
            self.history_lines.set(max_scroll);
        }
        if self.cursor_state.get_untracked() != cursor_vis {
            self.cursor_state.set(cursor_vis);
        }

        // Diff against previous frame and reuse unchanged row canvases.
        let placement = {
            let prev = self.prev_drawn.borrow();
            terminal_rows::place(&prev, &drawn_rows)
        };
        let old_slots = self.slots.get_untracked();
        let next_top = self.top.get_untracked() + placement.shift;
        let mut used_old = vec![false; old_slots.len()];
        for old_idx in placement.from.iter().flatten().copied() {
            if let Some(flag) = used_old.get_mut(old_idx) {
                *flag = true;
            }
        }
        // Recycle unused row slots into the bounded pool first (clearing old RowPaint immediately)
        // so repeated resizes/splits never leak signals or Rc<RowPaint> allocations under self.owner.
        {
            let mut pool = self.slot_pool.borrow_mut();
            let empty_paint = Rc::new(RowPaint::default());
            for (idx, slot) in old_slots.iter().enumerate() {
                if !used_old[idx] {
                    slot.paint.set(empty_paint.clone());
                    pool.push(slot.clone());
                }
            }
        }

        let mut next_slots = Vec::with_capacity(drawn_rows.len());
        let mut structure_changed = old_slots.len() != drawn_rows.len();

        for (y, row) in drawn_rows.iter().enumerate() {
            let target_at = next_top + y as i64;
            if let Some(old_idx) = placement.from[y]
                && let Some(slot) = old_slots.get(old_idx)
            {
                if old_idx != y {
                    structure_changed = true;
                }
                if slot.at.get_untracked() != target_at {
                    slot.at.set(target_at);
                }
                if !slot.paint.get_untracked().draws_as(&row.paint) {
                    slot.paint.set(row.paint.clone());
                }
                next_slots.push(slot.clone());
            } else {
                structure_changed = true;
                let paint = row.paint.clone();
                let slot = if let Some(reused) = self.slot_pool.borrow_mut().pop() {
                    reused.at.set(target_at);
                    reused.paint.set(paint);
                    reused
                } else {
                    let id = self.next_slot_id.get() + 1;
                    self.next_slot_id.set(id);
                    self.owner.run(|| RowSlot {
                        id,
                        at: signal(target_at),
                        paint: signal(paint),
                    })
                };
                next_slots.push(slot);
            }
        }

        *self.prev_drawn.borrow_mut() = drawn_rows;
        if self.top.get_untracked() != next_top {
            self.top.set(next_top);
        }
        if structure_changed {
            self.slots.set(next_slots);
        }
        self.emit_scroll_state();
    }

    fn point_to_cell(&self, x: f32, y: f32) -> (u16, u16, usize) {
        let m = self.metrics.get_untracked();
        let (px_, py_) = self.pad.get_untracked();
        let cols = self.cols.get_untracked().max(1);
        let rows = self.rows.get_untracked().max(1);
        let col = if x.is_finite() && m.cell_w > 0.0 {
            (((x - px_).max(0.0)) / m.cell_w).floor() as u16
        } else {
            0
        }
        .min(cols.saturating_sub(1));
        let row = if y.is_finite() && m.line_h > 0.0 {
            (((y - py_).max(0.0)) / m.line_h).floor() as u16
        } else {
            0
        }
        .min(rows.saturating_sub(1));
        let history = self.history_lines.get_untracked();
        let offset = self.scroll_offset.get_untracked().min(history);
        let abs_line = history.saturating_sub(offset) + usize::from(row);
        (col, row, abs_line)
    }

    fn point_to_selection_pos(&self, x: f32, y: f32) -> GridPos {
        let m = self.metrics.get_untracked();
        let (px_, py_) = self.pad.get_untracked();
        let cols = self.cols.get_untracked().max(1);
        let rows = self.rows.get_untracked().max(1);
        let col = if x.is_finite() && m.cell_w > 0.0 {
            (((x - px_).max(0.0) / m.cell_w).round() as u16).min(cols)
        } else {
            0
        };
        let row = if y.is_finite() && m.line_h > 0.0 {
            (((y - py_).max(0.0)) / m.line_h).floor() as u16
        } else {
            0
        }
        .min(rows.saturating_sub(1));
        let history = self.history_lines.get_untracked();
        let offset = self.scroll_offset.get_untracked().min(history);
        let abs_line = history.saturating_sub(offset) + usize::from(row);
        GridPos {
            line: abs_line,
            col,
        }
    }

    fn mouse_tracking_active(&self, modifiers: Modifiers) -> bool {
        // Shift always bypasses TUI mouse tracking so users can select & copy text inside vim/tmux/claude.
        if self.read_only.get_untracked() || modifiers.shift {
            return false;
        }
        self.grid.0.with(|g| {
            let modes = g.view().input_modes();
            modes.mouse_tracking_mode != MouseTracking::None
                && modes.mouse_encoding == MouseEncoding::Sgr
        })
    }

    fn report_mouse(
        &self,
        action: TerminalMouseAction,
        button: Option<TerminalMouseButton>,
        x: f32,
        y: f32,
        modifiers: Modifiers,
    ) -> bool {
        if self.read_only.get_untracked() || modifiers.shift {
            return false;
        }
        let mode = self.grid.0.with(|g| {
            let modes = g.view().input_modes();
            if modes.mouse_encoding == MouseEncoding::Sgr {
                modes.mouse_tracking_mode
            } else {
                MouseTracking::None
            }
        });
        let held = button.is_some();
        let wants = match mode {
            MouseTracking::None => false,
            MouseTracking::X10 => action == TerminalMouseAction::Press,
            MouseTracking::Vt200 => action != TerminalMouseAction::Move,
            MouseTracking::Drag => action != TerminalMouseAction::Move || held,
            MouseTracking::Any => true,
        };
        if !wants {
            return false;
        }
        let (col, _, abs_line) = self.point_to_cell(x, y);
        let screen_row = self.grid.0.with(|g| {
            let v = g.view();
            let h = v.history_size();
            let max_r = usize::from(v.size().rows()).saturating_sub(1);
            abs_line.saturating_sub(h).min(max_r) as u32
        });
        let event = TerminalMouseInput {
            action,
            button,
            col: u32::from(col),
            row: screen_row,
            modifiers,
        };
        if action == TerminalMouseAction::Move
            && self.last_mouse_report.get().as_ref() == Some(&event)
        {
            return true;
        }
        self.last_mouse_report
            .set((action == TerminalMouseAction::Move).then_some(event));
        self.cx.emit(TerminalViewEvent::Mouse(event));
        true
    }

    fn update_drag_selection(&self, x: f32, y: f32) {
        let Some(mut sel) = self.selection.get_untracked() else {
            return;
        };
        match sel.mode {
            SelectionMode::Char => {
                sel.end = self.point_to_selection_pos(x, y);
            }
            SelectionMode::Word => {
                let (col, _, abs_line) = self.point_to_cell(x, y);
                let (ws, we) = self
                    .grid
                    .0
                    .with(|g| terminal_query::word_range_at(g.view(), abs_line, col));
                if let Some((orig_s, orig_e)) = self.selection_origin.get() {
                    if ws < orig_s {
                        sel.anchor = orig_e;
                        sel.end = ws;
                    } else {
                        sel.anchor = orig_s;
                        sel.end = we;
                    }
                }
            }
            SelectionMode::Line => {
                let (_, _, abs_line) = self.point_to_cell(x, y);
                let (ls, le) = self
                    .grid
                    .0
                    .with(|g| terminal_query::logical_line_range(g.view(), abs_line));
                if let Some((orig_s, orig_e)) = self.selection_origin.get() {
                    if ls < orig_s {
                        sel.anchor = orig_e;
                        sel.end = ls;
                    } else {
                        sel.anchor = orig_s;
                        sel.end = le;
                    }
                }
            }
        }
        if self.selection.get_untracked() != Some(sel) {
            self.selection.set(Some(sel));
            self.rebuild_rows();
        }
    }

    fn stop_auto_scroll(&self) {
        if let Some(t) = self.auto_scroll.take() {
            t.cancel();
        }
    }

    fn maybe_start_auto_scroll(&self) {
        let (_, y) = self.drag_pos.get();
        let (_, vh) = self.view_size.get();
        let (_, py_) = self.pad.get_untracked();
        let out_top = y < py_;
        let out_bottom = y > (vh - py_).max(py_);
        if !out_top && !out_bottom {
            self.stop_auto_scroll();
            return;
        }
        // Keep the existing 45ms tick alive (it reads fresh drag_pos each tick) instead of stacking timers.
        if let Some(active) = self.auto_scroll.take() {
            self.auto_scroll.set(Some(active));
            return;
        }
        let ctrl = self.clone();
        let handle = set_timeout(Duration::from_millis(45), move || {
            ctrl.auto_scroll.set(None);
            if ctrl.drag.get() != Some(DragMode::Select) {
                return;
            }
            let (dx, dy) = ctrl.drag_pos.get();
            let (_, h) = ctrl.view_size.get();
            let (_, py) = ctrl.pad.get_untracked();
            if dy < py {
                ctrl.scroll_by(-2);
                ctrl.update_drag_selection(dx, dy);
                ctrl.maybe_start_auto_scroll();
            } else if dy > (h - py).max(py) {
                ctrl.scroll_by(2);
                ctrl.update_drag_selection(dx, dy);
                ctrl.maybe_start_auto_scroll();
            }
        });
        self.auto_scroll.set(Some(handle));
    }

    fn selected_text_now(&self) -> String {
        let Some(sel) = self.selection.get_untracked() else {
            return String::new();
        };
        if sel.is_empty() {
            return String::new();
        }
        self.grid
            .0
            .with(|g| terminal_query::extract_selection(g.view(), sel))
    }

    fn select_all(&self) {
        let (line_count, cols) = self.grid.0.with(|g| {
            let v = g.view();
            (v.line_count(), v.size().cols())
        });
        if line_count == 0 || cols == 0 {
            return;
        }
        self.selection.set(Some(GridSelection {
            anchor: GridPos { line: 0, col: 0 },
            end: GridPos {
                line: line_count - 1,
                col: cols,
            },
            mode: SelectionMode::Line,
        }));
        self.rebuild_rows();
    }

    fn clear_selection(&self) {
        if self.selection.get_untracked().is_some() {
            self.selection.set(None);
            self.selection_origin.set(None);
            self.rebuild_rows();
        }
    }

    fn update_hover(&self, x: f32, y: f32, modifiers: Modifiers) {
        let (vw, vh) = self.view_size.get();
        let over_sb = self.history_lines.get_untracked() > 0 && x >= vw - SCROLLBAR_HIT_WIDTH;
        if self.scrollbar_hover.get_untracked() != over_sb {
            self.scrollbar_hover.set(over_sb);
        }
        if over_sb {
            if self.hovered_link.get_untracked().is_some() {
                self.hovered_link.set(None);
                self.rebuild_rows();
            }
            self.cursor_icon.set(Cursor::Default);
            return;
        }
        let link_mod = if apple_os() {
            modifiers.cmd
        } else {
            modifiers.ctrl
        };
        if link_mod {
            let (col, _, abs_line) = self.point_to_cell(x, y);
            let link = self
                .grid
                .0
                .with(|g| terminal_query::link_at(g.view(), abs_line, col));
            let changed = self.hovered_link.get_untracked() != link;
            let has_link = link.is_some();
            if changed {
                self.hovered_link.set(link);
                self.rebuild_rows();
            }
            self.cursor_icon.set(if has_link {
                Cursor::Pointer
            } else {
                Cursor::Text
            });
        } else {
            if self.hovered_link.get_untracked().is_some() {
                self.hovered_link.set(None);
                self.rebuild_rows();
            }
            let tracking = self.mouse_tracking_active(modifiers);
            self.cursor_icon.set(if tracking {
                Cursor::Default
            } else {
                Cursor::Text
            });
        }
        let _ = vh;
    }

    fn sink_changed(&self, text: &str) {
        *self.sink_latest.borrow_mut() = text.to_owned();
        if self.composing.get() {
            return;
        }
        let typed = {
            let mut sent = self.sink_sent.borrow_mut();
            if self.sink_resetting.get() && text.len() < sent.len() {
                // Programmatic clear of the hidden input just landed; never emit synthetic backspaces.
                self.sink_resetting.set(false);
                let fresh = if text.is_empty() || sent.starts_with(text) {
                    String::new()
                } else {
                    text.to_owned()
                };
                *sent = text.to_owned();
                fresh
            } else {
                let typed = if text.starts_with(sent.as_str()) {
                    text[sent.len()..].to_owned()
                } else if let Some(rest) = sent.strip_prefix(text) {
                    "\x7f".repeat(rest.chars().count())
                } else {
                    let shared: usize = sent
                        .chars()
                        .zip(text.chars())
                        .take_while(|(a, b)| a == b)
                        .map(|(a, _)| a.len_utf8())
                        .sum();
                    text[shared..].to_owned()
                };
                *sent = text.to_owned();
                typed
            }
        };
        if !typed.is_empty() {
            self.send_data(&typed);
        }
        if text.len() > 256 && !self.sink_resetting.get() {
            self.sink_resetting.set(true);
            self.sink
                .set_selection(0, text.encode_utf16().count() as u32);
            self.sink.insert_text("");
        }
    }

    fn sink_composed(&self, c: &Composition) {
        let ended = self.composing.get() && !c.composing;
        self.composing.set(c.composing);
        self.composition.set(c.composing.then(|| c.text.clone()));
        if ended {
            let text = self.sink_latest.borrow().clone();
            self.sink_changed(&text);
        }
    }

    fn handle_file_drop(&self, e: &FileDropEvent) {
        self.cx.emit(TerminalViewEvent::FileDrag(false));
        let mut uris = e.uris.clone();
        uris.extend(terminal_keys::persist_dropped_files(&e.files));
        let mut parts = Vec::new();
        let powershell = self.powershell_quoting.get_untracked();
        let escaped = terminal_keys::escape_file_uris(&uris, powershell);
        if !escaped.is_empty() {
            parts.push(escaped);
        }
        parts.extend(
            e.links
                .iter()
                .filter(|l| !l.is_empty())
                .map(|l| terminal_keys::escape_shell_path(l, powershell)),
        );
        if parts.is_empty() {
            return;
        }
        self.sink.focus();
        self.send_paste(&format!("{} ", parts.join(" ")));
    }
}

pub(super) struct TerminalViewApi {
    ctrl: Option<TerminalController>,
}

#[methods]
impl TerminalViewApi {
    pub fn focus(&self) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.sink.focus();
        }
    }

    pub fn blur(&self) {
        if let Some(ctrl) = &self.ctrl
            && ctrl.focused.get_untracked()
        {
            dismiss_keyboard();
        }
    }

    pub fn refresh(&self) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.rev.update(|r| *r = r.wrapping_add(1));
        }
    }

    pub fn select_all(&self) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.select_all();
        }
    }

    pub fn clear_selection(&self) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.clear_selection();
        }
    }

    pub fn selected_text(&self) -> String {
        self.ctrl
            .as_ref()
            .map_or_else(String::new, TerminalController::selected_text_now)
    }

    pub fn has_selection(&self) -> bool {
        self.ctrl
            .as_ref()
            .is_some_and(|c| c.selection.get_untracked().is_some_and(|s| !s.is_empty()))
    }

    pub fn scroll_to_bottom(&self) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.scroll_to_bottom();
        }
    }

    pub fn scroll_to_top(&self) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.scroll_to_top();
        }
    }

    pub fn scroll_lines(&self, lines: f64) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.scroll_by(lines as isize);
        }
    }

    pub fn scroll_to_prompt(&self, up: bool) -> bool {
        self.ctrl.as_ref().is_some_and(|ctrl| ctrl.jump_prompt(up))
    }

    pub fn find_next(&self, backwards: bool) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.step_match(backwards);
        }
    }

    pub fn clear_screen(&self) {
        if let Some(ctrl) = &self.ctrl {
            ctrl.grid.0.with_mut(TerminalGrid::clear_local);
            ctrl.clear_selection();
            ctrl.scroll_to_bottom();
            ctrl.rev.update(|r| *r = r.wrapping_add(1));
        }
    }
}

fn apple_os() -> bool {
    matches!(os(), Os::MacOs | Os::Ios)
}

fn default_mono_family() -> String {
    if let Some(family) = nsh_base::theme().font_mono.clone()
        && !family.trim().is_empty()
    {
        return family.to_string();
    }
    if cfg!(windows) {
        "Cascadia Mono, Cascadia Code, Consolas, monospace".into()
    } else if cfg!(target_os = "macos") {
        "SF Mono, Menlo, PingFang SC, monospace".into()
    } else {
        "JetBrains Mono, DejaVu Sans Mono, monospace".into()
    }
}

fn css_mono_family(raw: &str) -> String {
    let families = nsh_core::css_font_families(raw);
    if families.is_empty() {
        "monospace".into()
    } else {
        families
    }
}

fn snap_cell_width(advance: f32, ratio: f32) -> f32 {
    let ratio = ratio.max(1.0);
    (advance.max(1.0) * ratio).round().max(1.0) / ratio
}

fn canvas_cols(cols: u16) -> u16 {
    cols.max(1).next_multiple_of(32)
}

fn scrollbar_thumb(offset: usize, history: usize, rows: usize, view_h: f32) -> Option<(f32, f32)> {
    if history == 0 || view_h <= SCROLLBAR_INSET_Y * 2.0 + 1.0 {
        return None;
    }
    let track_h = view_h - SCROLLBAR_INSET_Y * 2.0;
    let total = (history + rows.max(1)) as f32;
    let thumb_h = ((rows.max(1) as f32 / total) * track_h)
        .max(SCROLLBAR_MIN_THUMB.min(track_h))
        .min(track_h);
    let travel = (track_h - thumb_h).max(0.0);
    let progress = (history.saturating_sub(offset.min(history))) as f32 / history as f32;
    let top = SCROLLBAR_INSET_Y + progress * travel;
    Some((top, thumb_h))
}

fn scrollbar_offset_for_top(thumb_top: f32, thumb_h: f32, history: usize, view_h: f32) -> usize {
    if history == 0 {
        return 0;
    }
    let track_h = (view_h - SCROLLBAR_INSET_Y * 2.0).max(1.0);
    let travel = (track_h - thumb_h).max(0.0);
    if travel <= 0.0 {
        return 0;
    }
    let progress = ((thumb_top - SCROLLBAR_INSET_Y) / travel).clamp(0.0, 1.0);
    let top_row = (progress * history as f32).round() as usize;
    history.saturating_sub(top_row.min(history))
}

fn row_view(slot: RowSlot, metrics: Memo<Metrics>, cols: Signal<u16>) -> impl IntoElement {
    canvas(move || terminal_paint::draw_row(&slot.paint.get(), &metrics.get()))
        .label(move || {
            slot.paint
                .with(|p| SharedString::from(p.plain_text.clone()))
        })
        .absolute()
        .left_0()
        .top(move || Length::from(px(slot.at.get() as f32 * metrics.with(|m| m.line_h))))
        .w(move || {
            Length::from(px(canvas_cols(cols.get()) as f32
                * metrics.with(|m| m.cell_w)
                + 2.0))
        })
        .h(move || Length::from(px(metrics.with(|m| m.line_h))))
        .pointer_events(PointerEvents::None)
}

#[component(methods = TerminalViewApi)]
pub(super) fn TerminalView(
    props: TerminalViewProps,
    cx: Scope<TerminalViewEvent>,
) -> impl IntoElement {
    let Some(grid) = props.grid.get_untracked() else {
        cx.methods(TerminalViewApi { ctrl: None });
        return view().into_element();
    };

    let rev = signal(0u64);
    let focused = signal(false);
    let sink = element_ref();

    let metrics = computed(move || {
        let scale = if nsh_base::terminal::is_terminal() {
            1.0
        } else {
            nsh_core::element::font_scale().max(0.5)
        };
        let base_size = props
            .font_size
            .get()
            .map(|s| s as f32)
            .unwrap_or(13.0)
            .clamp(9.0, 28.0);
        let size = base_size * scale;
        let lh_factor = props
            .line_height
            .get()
            .map(|v| v as f32)
            .unwrap_or(1.38)
            .clamp(1.0, 2.2);
        let family_raw = props
            .font_family
            .get()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(default_mono_family);
        let family = css_mono_family(&family_raw);
        let font = format!("{size}px {family}");
        let bold = format!("bold {size}px {family}");
        let italic = format!("italic {size}px {family}");
        let bold_italic = format!("italic bold {size}px {family}");
        let tm = text_metrics(&font, "0000000000");
        let advance = (tm.width.0 / 10.0).max(4.0);
        let cell_w = snap_cell_width(advance, pixel_ratio());
        let line_h = (size * lh_factor).round().max(size + 2.0);
        let ascent = if tm.ascent.0 > 0.0 {
            tm.ascent.0
        } else {
            size * 0.8
        };
        let descent = if tm.descent.0 > 0.0 {
            tm.descent.0
        } else {
            size * 0.2
        };
        let leading = (line_h - (ascent + descent)).max(0.0);
        let baseline = (leading * 0.5 + ascent).round();
        Metrics {
            font,
            bold,
            italic,
            bold_italic,
            cell_w,
            advance,
            line_h,
            baseline,
            font_size: size,
        }
    });

    let theme = computed(move || {
        let palette = props.palette.get();
        let accent = props.accent.get();
        ThemeColors::from_palette(&palette, accent.as_deref(), None)
    });

    let pad = computed(move || {
        let px_ = props.padding_x.get().unwrap_or(10.0).max(0.0) as f32;
        let py_ = props.padding_y.get().unwrap_or(6.0).max(0.0) as f32;
        (px_, py_)
    });

    let find_active = computed(move || props.find_active.get().unwrap_or(false));

    let ctrl = TerminalController {
        owner: Owner::current(),
        grid: grid.clone(),
        cx,
        read_only: props.read_only,
        powershell_quoting: props.powershell_quoting,
        sink,
        focused,
        rev,
        metrics,
        theme,
        pad,
        find_active,
        view_size: Rc::new(Cell::new((0.0, 0.0))),
        view_h: signal(0.0),
        cols: signal(80),
        rows: signal(24),
        top: signal(0),
        slots: signal(Vec::new()),
        slot_pool: Rc::new(RefCell::new(Vec::new())),
        next_slot_id: Rc::new(Cell::new(0)),
        prev_drawn: Rc::new(RefCell::new(Vec::new())),
        scroll_offset: signal(0),
        history_lines: signal(0),
        has_new_output: signal(false),
        last_history_seen: Rc::new(Cell::new(0)),
        last_grid_rev: Rc::new(Cell::new(0)),
        selection: signal(None),
        selection_origin: Rc::new(Cell::new(None)),
        matches: Rc::new(RefCell::new(Vec::new())),
        current_match: signal(None),
        hovered_link: signal(None),
        cursor_icon: signal(Cursor::Text),
        scrollbar_hover: signal(false),
        scrollbar_dragging: signal(false),
        composition: signal(None),
        composing: Rc::new(Cell::new(false)),
        sink_sent: Rc::new(RefCell::new(String::new())),
        sink_latest: Rc::new(RefCell::new(String::new())),
        sink_resetting: Rc::new(Cell::new(false)),
        wheel_acc: Rc::new(Cell::new(0.0)),
        drag: Rc::new(Cell::new(None)),
        drag_pos: Rc::new(Cell::new((0.0, 0.0))),
        auto_scroll: Rc::new(Cell::new(None)),
        last_click: Rc::new(RefCell::new(None)),
        last_mouse_report: Rc::new(Cell::new(None)),
        last_scroll_emitted: Rc::new(Cell::new(None)),
        cursor_state: signal(CursorVisual::default()),
    };

    cx.methods(TerminalViewApi {
        ctrl: Some(ctrl.clone()),
    });

    // Rebuild dirty row canvases whenever output, theme, viewport height, read_only, or find_active changes.
    {
        let ctrl = ctrl.clone();
        effect(move || {
            ctrl.rev.get();
            ctrl.theme.with(|_| ());
            ctrl.metrics.with(|_| ());
            ctrl.view_h.get();
            props.read_only.get();
            ctrl.find_active.get();
            untracked(|| ctrl.rebuild_rows());
        });
    }

    // Re-run search when query or grid output changes (leading + trailing 180ms throttle on streaming output).
    {
        let ctrl = ctrl.clone();
        let last_query: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
        let last_run: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
        let trailing: Rc<Cell<Option<Spawned<()>>>> = Rc::new(Cell::new(None));
        effect(move || {
            let query = props
                .search_query
                .get()
                .map(|s| s.to_string())
                .unwrap_or_default();
            ctrl.rev.get();
            let changed = *last_query.borrow() != query;
            if !changed {
                if query.is_empty() {
                    if let Some(t) = trailing.take() {
                        t.cancel();
                    }
                    return;
                }
                if let Some(t) = last_run.get() {
                    let elapsed = t.elapsed();
                    let interval = Duration::from_millis(180);
                    if elapsed < interval {
                        // Schedule a trailing refresh so the final burst of output is never missed.
                        if let Some(old) = trailing.take() {
                            old.cancel();
                        }
                        let ctrl_t = ctrl.clone();
                        let last_query_t = last_query.clone();
                        let last_run_t = last_run.clone();
                        let trailing_t = trailing.clone();
                        let wait = interval
                            .saturating_sub(elapsed)
                            .max(Duration::from_millis(16));
                        let handle = set_timeout(wait, move || {
                            trailing_t.set(None);
                            let q = last_query_t.borrow().clone();
                            if !q.is_empty() {
                                last_run_t.set(Some(Instant::now()));
                                ctrl_t.refresh_search(&q, false);
                            }
                        });
                        trailing.set(Some(handle));
                        return;
                    }
                }
            }
            if let Some(old) = trailing.take() {
                old.cancel();
            }
            *last_query.borrow_mut() = query.clone();
            last_run.set(Some(Instant::now()));
            untracked(|| ctrl.refresh_search(&query, changed));
        });
    }

    // Bind terminal keys while focused (respecting Option-as-Alt and DECCKM).
    {
        let ctrl = ctrl.clone();
        effect(move || {
            if !ctrl.focused.get() || props.read_only.get() {
                return;
            }
            let opt_alt = props.option_as_alt.get().unwrap_or(true);
            let opts = KeyOptions {
                when: When::Always,
                repeat: true,
                for_focus: true,
                ..Default::default()
            };
            let cur_os = nsh_core::element::os();
            let apple = nsh_core::element::apple_keys();
            for spec in terminal_keys::key_specs(apple_os(), opt_alt) {
                // Skip platform-reserved shortcuts (e.g. f11 / ctrl+q / alt+f4 on Linux/Windows)
                // so on_key_with never panics on non-Apple hosts.
                let is_reserved = nsh_core::keymap::Keystroke::parse_with(&spec.stroke, apple)
                    .ok()
                    .and_then(|ks| ks.reserved(cur_os))
                    .is_some();
                if is_reserved {
                    continue;
                }
                let ctrl = ctrl.clone();
                let stroke = spec.stroke.clone();
                on_key_with(&stroke, opts, move |_| {
                    let app_cursor = ctrl
                        .grid
                        .0
                        .with(|g| g.view().input_modes().application_cursor_keys_mode);
                    ctrl.send_data(terminal_keys::encode_spec(&spec, app_cursor));
                });
            }
            let up = ctrl.clone();
            on_key_with("shift+pageup", opts, move |_| {
                let page = (up.rows.get_untracked() as isize - 1).max(1);
                up.scroll_by(-page);
            });
            let down = ctrl.clone();
            on_key_with("shift+pagedown", opts, move |_| {
                let page = (down.rows.get_untracked() as isize - 1).max(1);
                down.scroll_by(page);
            });
        });
    }

    // Fit terminal grid columns & rows to container bounds (immediate on first layout, debounced during drag).
    let last_emitted_size: Rc<Cell<Option<(u16, u16)>>> = Rc::new(Cell::new(None));
    let resize_timer: Rc<Cell<Option<Spawned<()>>>> = Rc::new(Cell::new(None));
    let fit: Rc<dyn Fn(f32, f32)> = {
        let ctrl = ctrl.clone();
        let last_emitted_size = last_emitted_size.clone();
        let resize_timer = resize_timer.clone();
        Rc::new(move |w: f32, h: f32| {
            let m = ctrl.metrics.get_untracked();
            let (px_, py_) = ctrl.pad.get_untracked();
            let inner_w = (w - px_ * 2.0).max(0.0);
            let inner_h = (h - py_ * 2.0).max(0.0);
            if inner_w < m.cell_w * 2.0 || inner_h < m.line_h {
                return;
            }
            let raw_cols = (inner_w / m.cell_w).floor().clamp(2.0, 1024.0) as u16;
            let raw_rows = (inner_h / m.line_h).floor().clamp(1.0, 1024.0) as u16;
            let fitted = TerminalSize::fit(raw_cols, raw_rows);
            let next = (fitted.cols(), fitted.rows());
            if last_emitted_size.get() == Some(next) {
                return;
            }
            let first = last_emitted_size.get().is_none();
            last_emitted_size.set(Some(next));
            if let Some(old) = resize_timer.take() {
                old.cancel();
            }
            if first {
                ctrl.cx.emit(TerminalViewEvent::Resize(
                    u32::from(next.0),
                    u32::from(next.1),
                ));
            } else {
                let cx = ctrl.cx;
                let timer = set_timeout(Duration::from_millis(45), move || {
                    cx.emit(TerminalViewEvent::Resize(
                        u32::from(next.0),
                        u32::from(next.1),
                    ));
                });
                resize_timer.set(Some(timer));
            }
        })
    };

    {
        let ctrl = ctrl.clone();
        let fit = fit.clone();
        effect(move || {
            ctrl.metrics.with(|_| ());
            ctrl.pad.get();
            pixel_ratio();
            let (w, h) = ctrl.view_size.get();
            if w > 0.0 && h > 0.0 {
                untracked(|| fit(w, h));
            }
        });
    }

    // Row canvas strip.
    let rows_strip = {
        let ctrl = ctrl.clone();
        view()
            .absolute()
            .inset_0()
            .translate_y(move || {
                DefiniteLength::from(px(
                    ctrl.pad.get().1 - ctrl.top.get() as f32 * ctrl.metrics.with(|m| m.line_h)
                ))
            })
            .translate_x(move || DefiniteLength::from(px(ctrl.pad.get().0)))
            .pointer_events(PointerEvents::None)
            .child(each(
                move || ctrl.slots.get(),
                |s| s.id,
                move |s, _| row_view(s.get_untracked(), ctrl.metrics, ctrl.cols),
            ))
    };

    // Multi-shape DECSCUSR cursor (solid Block/Bar/Underline when focused, hollow outline when blurred).
    let cursor_view = {
        let ctrl = ctrl.clone();
        when(
            move || ctrl.cursor_state.with(|c| c.visible) && ctrl.composition.with(Option::is_none),
            move || {
                let ctrl = ctrl.clone();
                view()
                    .test_id("terminal-cursor")
                    .absolute()
                    .pointer_events(PointerEvents::None)
                    .left(move || {
                        Length::from(px(ctrl.pad.get().0
                            + ctrl.cursor_state.with(|c| c.col) as f32
                                * ctrl.metrics.with(|m| m.cell_w)))
                    })
                    .top(move || {
                        Length::from(px(ctrl.pad.get().1
                            + ctrl.cursor_state.with(|c| c.row) as f32
                                * ctrl.metrics.with(|m| m.line_h)))
                    })
                    .w(move || {
                        let wide = ctrl.cursor_state.with(|c| c.wide);
                        let cells = if wide { 2.0 } else { 1.0 };
                        Length::from(px(ctrl.metrics.with(|m| m.cell_w) * cells))
                    })
                    .h(move || Length::from(px(ctrl.metrics.with(|m| m.line_h))))
                    .child(
                        canvas(move || {
                            let c = ctrl.cursor_state.get();
                            let m = ctrl.metrics.get();
                            let t = ctrl.theme.get();
                            let is_focused = ctrl.focused.get();
                            let w = m.cell_w * if c.wide { 2.0 } else { 1.0 };
                            let h = m.line_h;
                            let mut p = Painter::new();
                            if !is_focused || c.shape == CursorShape::HollowBlock {
                                p = p
                                    .stroke_color(t.fg.to_hsla(0.55))
                                    .line_width(px(1.0))
                                    .begin_path()
                                    .rect(Bounds::new(
                                        point(px(0.5), px(0.5)),
                                        size(px((w - 1.0).max(1.0)), px((h - 1.0).max(1.0))),
                                    ))
                                    .stroke();
                                return p;
                            }
                            match c.shape {
                                CursorShape::Beam => {
                                    p = p.fill_color(t.accent.to_hsla(0.95)).fill_rect(
                                        px(0.0),
                                        px(1.0),
                                        px(2.0),
                                        px((h - 2.0).max(2.0)),
                                    );
                                }
                                CursorShape::Underline => {
                                    p = p.fill_color(t.accent.to_hsla(0.95)).fill_rect(
                                        px(0.0),
                                        px((h - 2.0).max(0.0)),
                                        px(w),
                                        px(2.0),
                                    );
                                }
                                CursorShape::Block | CursorShape::HollowBlock => {
                                    p = p.fill_color(t.fg.to_hsla(0.88)).fill_rect(
                                        px(0.0),
                                        px(0.0),
                                        px(w),
                                        px(h),
                                    );
                                    if let Some(ch) = c.glyph {
                                        let font = m.font_for(c.bold, false);
                                        if let Some(cf) = nsh_core::canvas::CanvasFont::parse(font)
                                        {
                                            p = p.op(nsh_core::canvas::CanvasOp::Font(cf));
                                        }
                                        p = p
                                            .fill_color(t.bg.to_hsla(1.0))
                                            .text_baseline(
                                                nsh_core::canvas::CanvasTextBaseline::Alphabetic,
                                            )
                                            .text_align(nsh_core::canvas::CanvasTextAlign::Center)
                                            .fill_text(&ch, px(w * 0.5), px(m.baseline));
                                    }
                                }
                                CursorShape::Hidden => {}
                            }
                            p
                        })
                        .absolute()
                        .inset_0()
                        .pointer_events(PointerEvents::None),
                    )
            },
        )
    };

    // IME preedit overlay positioned directly at cursor.
    let ime_overlay = {
        let ctrl = ctrl.clone();
        when(
            move || ctrl.composition.with(Option::is_some),
            move || {
                let ctrl = ctrl.clone();
                view()
                    .absolute()
                    .pointer_events(PointerEvents::None)
                    .left(move || {
                        Length::from(px(ctrl.pad.get().0
                            + ctrl.cursor_state.with(|c| c.col) as f32
                                * ctrl.metrics.with(|m| m.cell_w)))
                    })
                    .top(move || {
                        Length::from(px(ctrl.pad.get().1
                            + ctrl.cursor_state.with(|c| c.row) as f32
                                * ctrl.metrics.with(|m| m.line_h)))
                    })
                    .h(move || Length::from(px(ctrl.metrics.with(|m| m.line_h))))
                    .bg(move || AdaptiveColor::from(ctrl.theme.get().bg.to_hsla(0.95)))
                    .border_b(px(1.5))
                    .border_color(move || AdaptiveColor::from(ctrl.theme.get().accent.to_hsla(1.0)))
                    .child(
                        text(move || ctrl.composition.get().unwrap_or_default())
                            .text_size(move || px(ctrl.metrics.with(|m| m.font_size)))
                            .text_color(move || {
                                AdaptiveColor::from(ctrl.theme.get().fg.to_hsla(1.0))
                            }),
                    )
            },
        )
    };

    // Minimal right-edge scrollbar (visible on hover, drag, or while scrolled up).
    let scrollbar_view = {
        let ctrl = ctrl.clone();
        when(
            move || {
                ctrl.history_lines.get() > 0
                    && (ctrl.scroll_offset.get() > 0
                        || ctrl.scrollbar_hover.get()
                        || ctrl.scrollbar_dragging.get())
            },
            move || {
                let ctrl = ctrl.clone();
                view()
                    .absolute()
                    .right(px(3.0))
                    .top(move || {
                        let (top, _) = scrollbar_thumb(
                            ctrl.scroll_offset.get(),
                            ctrl.history_lines.get(),
                            usize::from(ctrl.rows.get()),
                            ctrl.view_h.get(),
                        )
                        .unwrap_or((SCROLLBAR_INSET_Y, SCROLLBAR_MIN_THUMB));
                        Length::from(px(top))
                    })
                    .w(move || {
                        Length::from(px(
                            if ctrl.scrollbar_hover.get() || ctrl.scrollbar_dragging.get() {
                                6.0
                            } else {
                                4.0
                            },
                        ))
                    })
                    .h(move || {
                        let (_, h) = scrollbar_thumb(
                            ctrl.scroll_offset.get(),
                            ctrl.history_lines.get(),
                            usize::from(ctrl.rows.get()),
                            ctrl.view_h.get(),
                        )
                        .unwrap_or((SCROLLBAR_INSET_Y, SCROLLBAR_MIN_THUMB));
                        Length::from(px(h))
                    })
                    .rounded(px(3.0))
                    .bg(move || {
                        let alpha = if ctrl.scrollbar_dragging.get() {
                            0.55
                        } else if ctrl.scrollbar_hover.get() {
                            0.4
                        } else {
                            0.22
                        };
                        AdaptiveColor::from(ctrl.theme.get().fg.to_hsla(alpha))
                    })
                    .pointer_events(PointerEvents::None)
            },
        )
    };

    // Hidden IME / keyboard input sink placed at the cursor so system IME popups anchor cleanly.
    let sink_view = {
        let ctrl_change = ctrl.clone();
        let ctrl_comp = ctrl.clone();
        let ctrl_paste = ctrl.clone();
        let ctrl_focus = ctrl.clone();
        let ctrl_blur = ctrl.clone();
        let ctrl_pos = ctrl.clone();
        nsh_core::element::input()
            .element_ref(&ctrl.sink)
            .absolute()
            .left(move || {
                Length::from(px(ctrl_pos.pad.get().0
                    + ctrl_pos.cursor_state.with(|c| c.col) as f32
                        * ctrl_pos.metrics.with(|m| m.cell_w)))
            })
            .top(move || {
                Length::from(px(ctrl_pos.pad.get().1
                    + ctrl_pos.cursor_state.with(|c| c.row) as f32
                        * ctrl_pos.metrics.with(|m| m.line_h)))
            })
            .w(px(1.0))
            .h(move || Length::from(px(ctrl_pos.metrics.with(|m| m.line_h))))
            .pointer_events(PointerEvents::None)
            .p_0()
            .border(px(0.0))
            .bg(AdaptiveColor::TRANSPARENT)
            .text_color(AdaptiveColor::TRANSPARENT)
            .opacity(0.01)
            .caret(false)
            .auto_correct(false)
            .auto_capitalize(AutoCapitalize::None)
            .paste_behavior(PasteBehavior::Report)
            .value(String::new())
            .on_change(move |value: &str| ctrl_change.sink_changed(value))
            .on_composition_change(move |c: &Composition| ctrl_comp.sink_composed(c))
            .on_paste(move |e: &PasteEvent| {
                let files = terminal_keys::escape_file_uris(
                    &e.uris,
                    ctrl_paste.powershell_quoting.get_untracked(),
                );
                if !files.is_empty() {
                    ctrl_paste.send_paste(&files);
                } else if !e.text.is_empty() {
                    ctrl_paste.send_paste(&e.text);
                } else {
                    ctrl_paste.send_data(if cfg!(windows) { "\x1bv" } else { "\x16" });
                }
            })
            .label(move || props.accessibility_label.get())
            .on_focus(move || {
                ctrl_focus.focused.set(true);
                ctrl_focus.cx.emit(TerminalViewEvent::Focus);
            })
            .on_blur(move || {
                ctrl_blur.focused.set(false);
                ctrl_blur.cx.emit(TerminalViewEvent::Blur);
            })
    };

    let c_layout = ctrl.clone();
    let c_down = ctrl.clone();
    let c_move = ctrl.clone();
    let c_up = ctrl.clone();
    let c_touch = ctrl.clone();
    let c_wheel = ctrl.clone();
    let c_menu = ctrl.clone();
    let c_hover = ctrl.clone();
    let c_drag_enter = ctrl.clone();
    let c_drag_leave = ctrl.clone();
    let c_drop = ctrl.clone();
    let c_bg = ctrl.clone();
    let c_cur = ctrl.clone();

    view()
        .test_id("terminal-canvas")
        .focusable(false)
        .label(move || props.accessibility_label.get())
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(move || AdaptiveColor::from(c_bg.theme.get().bg.to_hsla(1.0)))
        .cursor(move || c_cur.cursor_icon.get())
        .on_layout(move |b: &Bounds<Points>| {
            let (w, h) = (b.size.width.0, b.size.height.0);
            c_layout.view_size.set((w, h));
            if (c_layout.view_h.get_untracked() - h).abs() > 0.5 {
                c_layout.view_h.set(h);
            }
            fit(w, h);
        })
        .on_press_down(move |e: &PressEvent| {
            let (x, y) = (e.position.x.0, e.position.y.0);
            c_down.sink.focus();
            let (vw, vh) = c_down.view_size.get();
            let history = c_down.history_lines.get_untracked();
            if history > 0
                && x >= vw - SCROLLBAR_HIT_WIDTH
                && let Some((thumb_top, thumb_h)) = scrollbar_thumb(
                    c_down.scroll_offset.get_untracked(),
                    history,
                    usize::from(c_down.rows.get_untracked()),
                    vh,
                )
            {
                let grab = if y >= thumb_top && y <= thumb_top + thumb_h {
                    y - thumb_top
                } else {
                    let target = scrollbar_offset_for_top(y - thumb_h * 0.5, thumb_h, history, vh);
                    c_down.scroll_to_offset(target);
                    thumb_h * 0.5
                };
                c_down.scrollbar_dragging.set(true);
                c_down.drag.set(Some(DragMode::Scrollbar {
                    grab_offset: grab,
                    thumb_h,
                }));
                return;
            }

            // Cmd+Click (Ctrl+Click on Win/Linux) opens link or workspace file.
            let link_mod = if apple_os() {
                e.modifiers.cmd
            } else {
                e.modifiers.ctrl
            };
            if link_mod {
                let (col, _, abs_line) = c_down.point_to_cell(x, y);
                let link = c_down
                    .grid
                    .0
                    .with(|g| terminal_query::link_at(g.view(), abs_line, col));
                if let Some(link) = link {
                    c_down
                        .cx
                        .emit(TerminalViewEvent::OpenLink(TerminalLinkInput {
                            kind: link.kind,
                            target: link.target,
                            line: link.line,
                            column: link.column,
                        }));
                    return;
                }
            }

            // Forward to TUI mouse tracking unless Shift is held.
            if c_down.report_mouse(
                TerminalMouseAction::Press,
                Some(TerminalMouseButton::Left),
                x,
                y,
                e.modifiers,
            ) {
                c_down
                    .drag
                    .set(Some(DragMode::Report(TerminalMouseButton::Left)));
                return;
            }

            // Shift+Click extends existing selection.
            if e.modifiers.shift
                && let Some(mut existing) = c_down.selection.get_untracked()
            {
                existing.end = c_down.point_to_selection_pos(x, y);
                existing.mode = SelectionMode::Char;
                c_down.selection.set(Some(existing));
                c_down.drag.set(Some(DragMode::Select));
                c_down.drag_pos.set((x, y));
                c_down.rebuild_rows();
                return;
            }

            // Detect single / double / triple click.
            let (col, _, abs_line) = c_down.point_to_cell(x, y);
            let now = Instant::now();
            let clicks = {
                let mut lc = c_down.last_click.borrow_mut();
                let count = match *lc {
                    Some(prev)
                        if now.duration_since(prev.at).as_millis() <= DOUBLE_CLICK_MS
                            && prev.line == abs_line
                            && prev.col.abs_diff(col) <= 1 =>
                    {
                        (prev.count % 3) + 1
                    }
                    _ => 1,
                };
                *lc = Some(ClickState {
                    at: now,
                    line: abs_line,
                    col,
                    count,
                });
                count
            };

            match clicks {
                2 => {
                    let (a, b) = c_down
                        .grid
                        .0
                        .with(|g| terminal_query::word_range_at(g.view(), abs_line, col));
                    c_down.selection_origin.set(Some((a, b)));
                    c_down.selection.set(Some(GridSelection {
                        anchor: a,
                        end: b,
                        mode: SelectionMode::Word,
                    }));
                }
                3 => {
                    let (a, b) = c_down
                        .grid
                        .0
                        .with(|g| terminal_query::logical_line_range(g.view(), abs_line));
                    c_down.selection_origin.set(Some((a, b)));
                    c_down.selection.set(Some(GridSelection {
                        anchor: a,
                        end: b,
                        mode: SelectionMode::Line,
                    }));
                }
                _ => {
                    let pos = c_down.point_to_selection_pos(x, y);
                    c_down.selection_origin.set(None);
                    c_down.selection.set(Some(GridSelection {
                        anchor: pos,
                        end: pos,
                        mode: SelectionMode::Char,
                    }));
                }
            }
            c_down.drag.set(Some(DragMode::Select));
            c_down.drag_pos.set((x, y));
            c_down.rebuild_rows();
        })
        // NSH emits Touch events continuously while dragging past click slop.
        .on_touch(move |e: &TouchEvent| {
            let Some(pt) = e.points.iter().find(|p| p.changed) else {
                return;
            };
            let (x, y) = (pt.location.x.0, pt.location.y.0);
            match e.phase {
                TouchPhase::Start => {}
                TouchPhase::Move => match c_touch.drag.get() {
                    Some(DragMode::Scrollbar {
                        grab_offset,
                        thumb_h,
                    }) => {
                        let (_, vh) = c_touch.view_size.get();
                        let history = c_touch.history_lines.get_untracked();
                        let next = scrollbar_offset_for_top(y - grab_offset, thumb_h, history, vh);
                        c_touch.scroll_to_offset(next);
                    }
                    Some(DragMode::Report(btn)) => {
                        c_touch.report_mouse(
                            TerminalMouseAction::Move,
                            Some(btn),
                            x,
                            y,
                            e.modifiers,
                        );
                    }
                    Some(DragMode::Select) => {
                        c_touch.drag_pos.set((x, y));
                        c_touch.update_drag_selection(x, y);
                        c_touch.maybe_start_auto_scroll();
                    }
                    None => {}
                },
                TouchPhase::End | TouchPhase::Cancel => {
                    c_touch.stop_auto_scroll();
                    c_touch.scrollbar_dragging.set(false);
                    if let Some(DragMode::Report(btn)) = c_touch.drag.take() {
                        c_touch.report_mouse(
                            TerminalMouseAction::Release,
                            Some(btn),
                            x,
                            y,
                            e.modifiers,
                        );
                    } else if let Some(sel) = c_touch.selection.get_untracked()
                        && sel.is_empty()
                    {
                        c_touch.selection.set(None);
                        c_touch.rebuild_rows();
                    }
                }
            }
        })
        .on_mouse_move(move |e: &MouseEvent| {
            let (x, y) = (e.position.x.0, e.position.y.0);
            match c_move.drag.get() {
                Some(DragMode::Scrollbar {
                    grab_offset,
                    thumb_h,
                }) => {
                    let (_, vh) = c_move.view_size.get();
                    let history = c_move.history_lines.get_untracked();
                    let next = scrollbar_offset_for_top(y - grab_offset, thumb_h, history, vh);
                    c_move.scroll_to_offset(next);
                }
                Some(DragMode::Report(btn)) => {
                    c_move.report_mouse(TerminalMouseAction::Move, Some(btn), x, y, e.modifiers);
                }
                Some(DragMode::Select) => {
                    c_move.drag_pos.set((x, y));
                    c_move.update_drag_selection(x, y);
                    c_move.maybe_start_auto_scroll();
                }
                None => {
                    let btn = e.pressed_button.and_then(TerminalMouseButton::from_button);
                    if btn.is_none() {
                        c_move.update_hover(x, y, e.modifiers);
                    }
                    c_move.report_mouse(TerminalMouseAction::Move, btn, x, y, e.modifiers);
                }
            }
        })
        .on_mouse_up(move |e: &MouseEvent| {
            let (x, y) = (e.position.x.0, e.position.y.0);
            c_up.stop_auto_scroll();
            c_up.scrollbar_dragging.set(false);
            if let Some(DragMode::Report(btn)) = c_up.drag.take() {
                c_up.report_mouse(TerminalMouseAction::Release, Some(btn), x, y, e.modifiers);
            } else if let Some(btn @ (TerminalMouseButton::Right | TerminalMouseButton::Middle)) =
                e.button.and_then(TerminalMouseButton::from_button)
            {
                c_up.report_mouse(TerminalMouseAction::Release, Some(btn), x, y, e.modifiers);
            } else if let Some(sel) = c_up.selection.get_untracked()
                && sel.is_empty()
            {
                c_up.selection.set(None);
                c_up.rebuild_rows();
            }
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            c_hover.scrollbar_hover.set(false);
            if c_hover.hovered_link.get_untracked().is_some() {
                c_hover.hovered_link.set(None);
                c_hover.rebuild_rows();
            }
        })
        .on_wheel(move |e: &WheelEvent| {
            let lh = c_wheel.metrics.get_untracked().line_h.max(1.0);
            let delta = e.delta.points(px(lh)).y.0 / lh;
            let acc = c_wheel.wheel_acc.get() + delta;
            let whole = acc.trunc() as isize;
            c_wheel.wheel_acc.set(acc - whole as f32);
            if whole == 0 {
                return;
            }
            if c_wheel.mouse_tracking_active(e.modifiers) {
                let action = if whole < 0 {
                    TerminalMouseAction::WheelUp
                } else {
                    TerminalMouseAction::WheelDown
                };
                for _ in 0..(whole.unsigned_abs()).min(32) {
                    c_wheel.report_mouse(action, None, e.position.x.0, e.position.y.0, e.modifiers);
                }
                return;
            }
            let alt_screen = c_wheel.grid.0.with(|g| g.view().is_alternate_screen());
            if alt_screen && !c_wheel.read_only.get_untracked() {
                // Send arrow keys on alternate screen (less, man, git log) when mouse tracking is off.
                let app_cursor = c_wheel
                    .grid
                    .0
                    .with(|g| g.view().input_modes().application_cursor_keys_mode);
                let seq = if whole < 0 {
                    if app_cursor { "\x1bOA" } else { "\x1b[A" }
                } else if app_cursor {
                    "\x1bOB"
                } else {
                    "\x1b[B"
                };
                let count = whole.unsigned_abs().min(12);
                c_wheel.send_data(&seq.repeat(count));
                return;
            }
            c_wheel.scroll_by(whole);
        })
        .on_context_menu(move |e: &ContextMenuEvent| {
            let has_sel = c_menu
                .selection
                .get_untracked()
                .is_some_and(|s| !s.is_empty());
            if !has_sel
                && e.pointer_type.is_some()
                && c_menu.report_mouse(
                    TerminalMouseAction::Press,
                    Some(TerminalMouseButton::Right),
                    e.position.x.0,
                    e.position.y.0,
                    e.modifiers,
                )
            {
                return;
            }
            let selected_text = c_menu.selected_text_now();
            c_menu
                .cx
                .emit(TerminalViewEvent::ContextMenu(TerminalContextMenuEvent {
                    x: f64::from(e.page_position.x.0),
                    y: f64::from(e.page_position.y.0),
                    has_selection: !selected_text.is_empty(),
                    selected_text,
                }));
        })
        .on_file_drag_enter(move |_: &FileDragEvent| {
            c_drag_enter.cx.emit(TerminalViewEvent::FileDrag(true));
        })
        .on_file_drag_leave(move || {
            c_drag_leave.cx.emit(TerminalViewEvent::FileDrag(false));
        })
        .on_file_drop(move |e: &FileDropEvent| {
            c_drop.handle_file_drop(e);
        })
        .child(rows_strip)
        .child(cursor_view)
        .child(ime_overlay)
        .child(scrollbar_view)
        .child(sink_view)
        .into_element()
}
