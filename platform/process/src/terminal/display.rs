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

//! Lossless display capture and installation. This is not a parser checkpoint.
use super::{Events, Screen};
use alacritty_terminal::{
    Term,
    event::EventListener,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::{
        TermMode,
        cell::{Cell, Flags},
        color,
    },
    vte::ansi::{self, Handler},
};
use maka_plugin_core::terminal::{
    MouseTracking, TerminalCursor, TerminalInputModes, TerminalSize,
    display::{self, Color, Display, Metadata, Row, Run, Style},
};

pub use alacritty_terminal::term::cell::Flags as CellFlags;

pub type HyperlinkSpan = (String, Vec<(usize, u16, u16)>);

#[derive(Clone, Copy)]
pub enum View<'a> {
    Live(&'a Screen),
    Settled(&'a Display),
}

impl View<'_> {
    pub fn size(self) -> TerminalSize {
        match self {
            Self::Live(screen) => screen.size(),
            Self::Settled(display) => display.metadata.size,
        }
    }

    pub fn history_size(self) -> usize {
        match self {
            Self::Live(screen) => screen.history_size(),
            Self::Settled(display) => display.scrollback.len(),
        }
    }

    pub fn line_count(self) -> usize {
        self.history_size() + usize::from(self.size().rows())
    }

    pub fn is_alternate_screen(self) -> bool {
        match self {
            Self::Live(screen) => screen.state.term.mode().contains(TermMode::ALT_SCREEN),
            Self::Settled(display) => display.metadata.alternate_screen,
        }
    }

    pub fn bracketed_paste(self) -> bool {
        match self {
            Self::Live(screen) => screen.bracketed_paste(),
            Self::Settled(_) => false,
        }
    }

    pub fn cursor(self) -> TerminalCursor {
        match self {
            Self::Live(screen) => {
                let term = &screen.state.term;
                let mut pos = cursor(term);
                pos.visible &= term.cursor_style().shape != ansi::CursorShape::Hidden;
                pos
            }
            Self::Settled(display) => {
                let mut pos = display.metadata.cursor.clone();
                pos.visible &= display.metadata.cursor_shape != display::CursorShape::Hidden;
                pos
            }
        }
    }

    pub fn cursor_shape(self) -> display::CursorShape {
        match self {
            Self::Live(screen) => match screen.state.term.cursor_style().shape {
                ansi::CursorShape::Block => display::CursorShape::Block,
                ansi::CursorShape::Underline => display::CursorShape::Underline,
                ansi::CursorShape::Beam => display::CursorShape::Beam,
                ansi::CursorShape::HollowBlock => display::CursorShape::HollowBlock,
                ansi::CursorShape::Hidden => display::CursorShape::Hidden,
            },
            Self::Settled(display) => display.metadata.cursor_shape,
        }
    }

    pub fn line_wrapped(self, index: usize) -> bool {
        if index >= self.line_count() {
            return false;
        }
        match self {
            Self::Live(screen) => {
                let term = &screen.state.term;
                let cols = term.columns();
                if cols == 0 {
                    return false;
                }
                let row = &term.grid()[Line(index as i32 - screen.history_size() as i32)];
                row[Column(cols - 1)].flags.contains(Flags::WRAPLINE)
            }
            Self::Settled(display) => {
                let history = display.scrollback.len();
                let row = if index < history {
                    &display.scrollback[index]
                } else {
                    &display.screen[index - history]
                };
                row.last().is_some_and(|run| {
                    CellFlags::from_bits_retain(run.style.flags).contains(CellFlags::WRAPLINE)
                })
            }
        }
    }

    pub fn visit_line_cells(
        self,
        index: usize,
        scratch: &mut String,
        mut visit: impl FnMut(u16, u16, &str, &Style),
    ) {
        if index >= self.line_count() {
            return;
        }
        match self {
            Self::Live(screen) => {
                let term = &screen.state.term;
                let row = &term.grid()[Line(index as i32 - screen.history_size() as i32)];
                for column in 0..term.columns() {
                    let cell = &row[Column(column)];
                    if cell
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        continue;
                    }
                    let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                        2u16
                    } else {
                        1u16
                    };
                    scratch.clear();
                    scratch.push(cell.c);
                    scratch.extend(cell.zerowidth().unwrap_or_default());
                    let style = cell_style(cell);
                    visit(column as u16, width, scratch, &style);
                }
            }
            Self::Settled(display) => {
                let history = display.scrollback.len();
                let row = if index < history {
                    &display.scrollback[index]
                } else {
                    &display.screen[index - history]
                };
                let mut col = 0u16;
                for run in row {
                    let flags = CellFlags::from_bits_retain(run.style.flags);
                    if flags.contains(CellFlags::WIDE_CHAR_SPACER) {
                        continue;
                    }
                    if flags.contains(CellFlags::LEADING_WIDE_CHAR_SPACER) {
                        col = col.saturating_add(1);
                        continue;
                    }
                    let width = if flags.contains(CellFlags::WIDE_CHAR) {
                        2u16
                    } else {
                        1u16
                    };
                    let mut chars = run.text.chars().peekable();
                    while let Some(ch) = chars.next() {
                        scratch.clear();
                        scratch.push(ch);
                        while let Some(&next) = chars.peek() {
                            if unicode_width::UnicodeWidthChar::width(next) == Some(0) {
                                scratch.push(chars.next().unwrap());
                            } else {
                                break;
                            }
                        }
                        visit(col, width, scratch, &run.style);
                        col = col.saturating_add(width);
                    }
                }
            }
        }
    }

    /// Resolve the native OSC 8 hyperlink `(uri, spans)` covering `(index, col)` across
    /// `start_line..=end_line` without per-cell String allocations.
    pub fn hyperlink_span_at(
        self,
        index: usize,
        col: u16,
        start_line: usize,
        end_line: usize,
        allow_uri: impl FnOnce(&str) -> bool,
    ) -> Option<HyperlinkSpan> {
        let line_count = self.line_count();
        if index >= line_count {
            return None;
        }
        match self {
            Self::Live(screen) => {
                let term = &screen.state.term;
                let cols = term.columns();
                let c = usize::from(col);
                if cols == 0 || c >= cols {
                    return None;
                }
                let hist = screen.history_size() as i32;
                let target = term.grid()[Line(index as i32 - hist)][Column(c)].hyperlink()?;
                let uri = target.uri().trim();
                if !allow_uri(uri) {
                    return None;
                }
                let lo = start_line.min(line_count - 1);
                let hi = end_line.min(line_count - 1);
                let cols_u16 = cols as u16;
                let mut spans = Vec::new();
                for l in lo..=hi {
                    let row = &term.grid()[Line(l as i32 - hist)];
                    let mut run_start: Option<u16> = None;
                    for col_idx in 0..cols {
                        let same = row[Column(col_idx)]
                            .hyperlink()
                            .is_some_and(|h| h == target);
                        match (run_start, same) {
                            (None, true) => run_start = Some(col_idx as u16),
                            (Some(sc), false) => {
                                spans.push((l, sc, col_idx as u16));
                                run_start = None;
                            }
                            _ => {}
                        }
                    }
                    if let Some(sc) = run_start {
                        spans.push((l, sc, cols_u16));
                    }
                }
                if spans.is_empty() {
                    spans.push((index, col, (col + 1).min(cols_u16)));
                }
                Some((uri.to_owned(), spans))
            }
            Self::Settled(_) => None,
        }
    }

    pub fn input_modes(self) -> TerminalInputModes {
        match self {
            Self::Live(screen) => screen.input_modes(),
            Self::Settled(display) => display.metadata.input,
        }
    }

    pub fn mouse_tracking(self) -> MouseTracking {
        self.input_modes().mouse_tracking_mode
    }

    pub fn palette(self, index: u16) -> Option<[u8; 3]> {
        match self {
            Self::Live(screen) if usize::from(index) < color::COUNT => {
                screen.state.term.colors()[usize::from(index)].map(|rgb| [rgb.r, rgb.g, rgb.b])
            }
            Self::Live(_) => None,
            Self::Settled(display) => display
                .metadata
                .palette
                .iter()
                .find_map(|&(i, rgb)| (i == index).then_some(rgb)),
        }
    }

    pub fn visit_line(
        self,
        index: usize,
        scratch: &mut String,
        mut visit: impl FnMut(&str, &Style),
    ) {
        if index >= self.line_count() {
            return;
        }
        match self {
            Self::Settled(display) => {
                let history = display.scrollback.len();
                let row = if index < history {
                    &display.scrollback[index]
                } else {
                    &display.screen[index - history]
                };
                for run in row {
                    if !CellFlags::from_bits_retain(run.style.flags)
                        .contains(CellFlags::WIDE_CHAR_SPACER)
                    {
                        visit(&run.text, &run.style);
                    }
                }
            }
            Self::Live(screen) => {
                let term = &screen.state.term;
                let row = &term.grid()[Line(index as i32 - screen.history_size() as i32)];
                let mut style = None;
                scratch.clear();
                for column in 0..term.columns() {
                    let cell = &row[Column(column)];
                    if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        continue;
                    }
                    let next = cell_style(cell);
                    if let Some(previous) = &style
                        && previous != &next
                    {
                        visit(scratch, previous);
                        scratch.clear();
                    }
                    style = Some(next);
                    scratch.push(cell.c);
                    scratch.extend(cell.zerowidth().unwrap_or_default());
                }
                if let Some(style) = style {
                    visit(scratch, &style);
                }
            }
        }
    }
}

fn cursor(term: &Term<Events>) -> TerminalCursor {
    let point = term.grid().cursor.point;
    TerminalCursor {
        x: point.column.0 as u16,
        y: point.line.0.max(0) as u16,
        visible: term.mode().contains(TermMode::SHOW_CURSOR),
    }
}

fn cell_style(cell: &Cell) -> Style {
    Style {
        foreground: color(cell.fg),
        background: color(cell.bg),
        flags: cell.flags.bits(),
        underline: cell.underline_color().map(color),
    }
}

impl Screen {
    /// Capture even a sticky-failed parser's structurally valid grid. The failed
    /// display includes only the applied prefix, and is explicitly incomplete.
    pub fn display(&self) -> Display {
        let mut metadata = metadata(&self.state.term, self);
        metadata.truncated |= self.failed;
        let mut display = Display {
            metadata,
            screen: rows(&self.state.term, 0..self.state.term.screen_lines() as i32),
            scrollback: Vec::new(),
            last_alternate_screen: self.state.last_alternate.clone(),
        };
        let mut remaining = display::MAX_DISPLAY_BYTES
            .checked_sub(display.encoded_size())
            .expect("bounded native viewports fit the display allowance");
        for line in (-(self.state.term.history_size() as i32)..0).rev() {
            let row = row(&self.state.term, line);
            let bytes = serde_json::to_vec(&row).expect("serializable row").len()
                + usize::from(!display.scrollback.is_empty());
            let Some(rest) = remaining.checked_sub(bytes) else {
                display.metadata.truncated = true;
                break;
            };
            remaining = rest;
            display.scrollback.push(row);
        }
        display.scrollback.reverse();
        display
    }
}

fn metadata(term: &Term<Events>, screen: &Screen) -> Metadata {
    let style = term.cursor_style();
    Metadata {
        size: screen.size(),
        cursor: cursor(term),
        cursor_shape: match style.shape {
            ansi::CursorShape::Block => display::CursorShape::Block,
            ansi::CursorShape::Underline => display::CursorShape::Underline,
            ansi::CursorShape::Beam => display::CursorShape::Beam,
            ansi::CursorShape::HollowBlock => display::CursorShape::HollowBlock,
            ansi::CursorShape::Hidden => display::CursorShape::Hidden,
        },
        cursor_blinking: style.blinking,
        alternate_screen: term.mode().contains(TermMode::ALT_SCREEN),
        truncated: screen.state.truncated,
        input: screen.input_modes(),
        palette: (0..color::COUNT)
            .filter_map(|index| {
                term.colors()[index].map(|rgb| (index as u16, [rgb.r, rgb.g, rgb.b]))
            })
            .collect(),
    }
}

pub(super) fn rows(term: &Term<Events>, lines: std::ops::Range<i32>) -> Vec<Row> {
    lines.map(|line| row(term, line)).collect()
}
fn row(term: &Term<Events>, line: i32) -> Row {
    let mut out: Row = Vec::new();
    let mut columns = 0;
    for column in 0..term.columns() {
        let cell = &term.grid()[Line(line)][Column(column)];
        let style = cell_style(cell);
        if out.last().is_none_or(|run| run.style != style) {
            out.push(Run {
                style,
                text: String::new(),
                lengths: Vec::new(),
            });
            columns = 0;
        }
        let run = out.last_mut().unwrap();
        let extra = cell.zerowidth().unwrap_or_default();
        if !extra.is_empty() && run.lengths.is_empty() {
            run.lengths.resize(columns, 1);
        }
        if !run.lengths.is_empty() || !extra.is_empty() {
            run.lengths.push((extra.len() + 1) as u8);
        }
        run.text.push(cell.c);
        run.text.extend(extra);
        columns += 1;
    }
    out
}
fn color(color: ansi::Color) -> Color {
    match color {
        ansi::Color::Named(color) => Color::Named(color as u16),
        ansi::Color::Indexed(index) => Color::Indexed(index),
        ansi::Color::Spec(rgb) => Color::Rgb([rgb.r, rgb.g, rgb.b]),
    }
}

fn native_color(color: Color) -> Result<ansi::Color, &'static str> {
    use ansi::NamedColor::*;
    Ok(match color {
        Color::Rgb([r, g, b]) => ansi::Color::Spec(ansi::Rgb { r, g, b }),
        Color::Indexed(index) => ansi::Color::Indexed(index),
        Color::Named(index) => ansi::Color::Named(match index {
            0 => Black,
            1 => Red,
            2 => Green,
            3 => Yellow,
            4 => Blue,
            5 => Magenta,
            6 => Cyan,
            7 => White,
            8 => BrightBlack,
            9 => BrightRed,
            10 => BrightGreen,
            11 => BrightYellow,
            12 => BrightBlue,
            13 => BrightMagenta,
            14 => BrightCyan,
            15 => BrightWhite,
            256 => Foreground,
            257 => Background,
            258 => Cursor,
            259 => DimBlack,
            260 => DimRed,
            261 => DimGreen,
            262 => DimYellow,
            263 => DimBlue,
            264 => DimMagenta,
            265 => DimCyan,
            266 => DimWhite,
            267 => BrightForeground,
            268 => DimForeground,
            _ => return Err("invalid named terminal color"),
        }),
    })
}

/// Install into a fresh display-only Term, retaining exact physical cells for
/// scroll and selection. Callers must never continue a raw parser from this grid.
pub fn install<T: EventListener>(
    term: &mut Term<T>,
    display: &Display,
) -> Result<(), &'static str> {
    display.validate()?;
    let meta = &display.metadata;
    if term.columns() != usize::from(meta.size.cols())
        || term.screen_lines() != usize::from(meta.size.rows())
    {
        return Err("terminal display geometry mismatch");
    }
    if meta.alternate_screen != term.mode().contains(TermMode::ALT_SCREEN) {
        term.swap_alt();
    }
    term.grid_mut().update_history(display.scrollback.len());
    term.grid_mut().initialize_all();
    let history = display.scrollback.len() as i32;
    for (line, row) in display.scrollback.iter().chain(&display.screen).enumerate() {
        install_row(term, Line(line as i32 - history), row)?;
    }
    for &(index, [r, g, b]) in &meta.palette {
        if usize::from(index) >= color::COUNT {
            return Err("invalid terminal palette index");
        }
        term.set_color(usize::from(index), ansi::Rgb { r, g, b });
    }
    term.grid_mut().cursor.point = Point::new(
        Line(i32::from(meta.cursor.y)),
        Column(usize::from(meta.cursor.x)),
    );
    term.set_cursor_style(Some(ansi::CursorStyle {
        shape: match meta.cursor_shape {
            display::CursorShape::Block => ansi::CursorShape::Block,
            display::CursorShape::Underline => ansi::CursorShape::Underline,
            display::CursorShape::Beam => ansi::CursorShape::Beam,
            display::CursorShape::HollowBlock => ansi::CursorShape::HollowBlock,
            display::CursorShape::Hidden => ansi::CursorShape::Hidden,
        },
        blinking: meta.cursor_blinking,
    }));
    let show = ansi::NamedPrivateMode::ShowCursor.into();
    if meta.cursor.visible {
        term.set_private_mode(show);
    } else {
        term.unset_private_mode(show);
    }
    Ok(())
}
fn install_row<T: EventListener>(
    term: &mut Term<T>,
    line: Line,
    row: &Row,
) -> Result<(), &'static str> {
    let mut column = 0;
    for run in row {
        let mut text = run.text.chars();
        let mut lengths = run.lengths.iter();
        while let Some(c) = text.next() {
            let length = if run.lengths.is_empty() {
                1
            } else {
                usize::from(*lengths.next().ok_or("terminal run lengths exhausted")?)
            };
            if !(1..=33).contains(&length) || column >= term.columns() {
                return Err("invalid terminal cell count");
            }
            let mut cell = Cell {
                c,
                fg: native_color(run.style.foreground)?,
                bg: native_color(run.style.background)?,
                flags: Flags::from_bits(run.style.flags).ok_or("invalid terminal cell flags")?,
                extra: None,
            };
            cell.set_underline_color(run.style.underline.map(native_color).transpose()?);
            for _ in 1..length {
                cell.push_zerowidth(text.next().ok_or("terminal cell text exhausted")?);
            }
            term.grid_mut()[line][Column(column)] = cell;
            column += 1;
        }
        if lengths.next().is_some() {
            return Err("excess terminal run lengths");
        }
    }
    if column != term.columns() {
        return Err("terminal row geometry mismatch");
    }
    Ok(())
}
