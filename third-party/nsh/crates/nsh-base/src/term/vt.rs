//! NSH's own terminal emulator: `vte`'s parser (the one Alacritty uses)
//! over a grid of cells. It covers what shells and full-screen programs
//! use: printing with wrap and wide characters, cursor moves, erasing,
//! inserting and deleting, scroll regions, SGR colors (16, 256, 24-bit),
//! the alternate screen, cursor visibility, bracketed paste, application
//! cursor keys, titles, the bell and the device queries programs wait on.

use std::collections::VecDeque;

use unicode_width::UnicodeWidthChar;
use vte::{Params, Parser, Perform};

use super::emulator::{
    TerminalColor, TerminalCursor, TerminalEmulator, TerminalEmulatorEvent, TerminalLine,
    TerminalModes, TerminalRun, TerminalSize, TerminalStyle,
};

/// How much of a character a cell holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Width {
    /// A character one column wide, or a blank.
    #[default]
    Narrow,
    /// The left half of a wide character: the next cell is its
    /// [`Width::SpacerTail`].
    Wide,
    /// The right half of a wide character, drawn by the cell before it.
    SpacerTail,
    /// The last column, left blank because the wide character printed
    /// there did not fit and wrapped to the next row.
    SpacerHead,
}

/// One cell. Every [`Width::Wide`] cell is followed by a
/// [`Width::SpacerTail`] and every tail follows a wide cell
/// ([`wide_cells_intact`]): an edge of a write, an erase or a shift that
/// falls between the halves first blanks both ([`clear_wide_at`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cell {
    ch: char,
    // One byte, which the cell's padding has room for: a cell stays the
    // size of a character and a style.
    width: Width,
    style: TerminalStyle,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            width: Width::Narrow,
            style: TerminalStyle::default(),
        }
    }
}

type Row = Vec<Cell>;

fn blank_cell(style: TerminalStyle) -> Cell {
    // Erased cells keep only the background, as xterm's do.
    Cell {
        style: TerminalStyle {
            bg: style.bg,
            ..TerminalStyle::default()
        },
        ..Cell::default()
    }
}

fn blank(cols: usize, style: TerminalStyle) -> Row {
    vec![blank_cell(style); cols]
}

/// Repairs the wide character that the edge before column `x` splits:
/// when cell `x` is the right half of one, both halves become blanks
/// (keeping their style), as xterm's do. Every write, erase and shift
/// calls it at both edges of its range, so no half is left without the
/// other (an orphaned left half draws a glyph over its neighbor, an
/// orphaned right half hides the cell's text). An edge at either end of
/// the row splits nothing.
fn clear_wide_at(row: &mut [Cell], x: usize) {
    if x == 0 || row.get(x).is_none_or(|c| c.width != Width::SpacerTail) {
        return;
    }
    for cell in &mut row[x - 1..=x] {
        cell.ch = ' ';
        cell.width = Width::Narrow;
    }
}

/// A wrap's spacer that is no longer in the last column (cells deleted
/// before it, or the row widened) is a plain blank.
fn unmark_wrap_spacer(row: &mut [Cell]) {
    if let Some(last) = row.last_mut()
        && last.width == Width::SpacerHead
    {
        last.width = Width::Narrow;
    }
}

/// Fits a row to `cols` columns, blanking a wide character the new edge
/// cuts.
fn resize_row(row: &mut Row, cols: usize) {
    clear_wide_at(row, cols);
    if cols > row.len() {
        unmark_wrap_spacer(row);
    }
    row.resize(cols, Cell::default());
}

/// Whether every wide character in `row` has both halves, and a wrap's
/// spacer is in the last column.
fn wide_cells_intact(row: &[Cell]) -> bool {
    row.iter().enumerate().all(|(x, c)| match c.width {
        Width::Narrow => true,
        Width::Wide => row.get(x + 1).is_some_and(|t| t.width == Width::SpacerTail),
        Width::SpacerTail => x > 0 && row[x - 1].width == Width::Wide,
        Width::SpacerHead => x + 1 == row.len(),
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct Saved {
    x: usize,
    y: usize,
    style: TerminalStyle,
}

struct State {
    cols: usize,
    rows: usize,
    screen: Vec<Row>,
    scrollback: VecDeque<Row>,
    max_scrollback: usize,
    /// The primary screen while the alternate one shows.
    primary: Option<(Vec<Row>, Saved)>,
    x: usize,
    y: usize,
    /// The last column was printed: the next character wraps first.
    wrap_pending: bool,
    style: TerminalStyle,
    saved: Saved,
    top: usize,
    bottom: usize,
    cursor_visible: bool,
    auto_wrap: bool,
    modes: TerminalModes,
    events: Vec<TerminalEmulatorEvent>,
}

/// NSH's own [`TerminalEmulator`] (see the module doc).
pub struct VtEmulator {
    parser: Parser,
    state: State,
}

impl VtEmulator {
    /// An emulator with a screen of `size` keeping `scrollback` lines.
    pub fn new(size: TerminalSize, scrollback: usize) -> Self {
        let (cols, rows) = (size.cols.max(1) as usize, size.rows.max(1) as usize);
        Self {
            parser: Parser::new(),
            state: State {
                cols,
                rows,
                screen: vec![blank(cols, TerminalStyle::default()); rows],
                scrollback: VecDeque::new(),
                max_scrollback: scrollback,
                primary: None,
                x: 0,
                y: 0,
                wrap_pending: false,
                style: TerminalStyle::default(),
                saved: Saved::default(),
                top: 0,
                bottom: rows - 1,
                cursor_visible: true,
                auto_wrap: true,
                modes: TerminalModes::default(),
                events: Vec::new(),
            },
        }
    }
}

impl TerminalEmulator for VtEmulator {
    fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.state, bytes);
    }

    fn resize(&mut self, size: TerminalSize) {
        self.state
            .resize(size.cols.max(1) as usize, size.rows.max(1) as usize);
    }

    fn line_count(&self) -> usize {
        self.state.scrollback.len() + self.state.rows
    }

    fn line(&self, index: usize) -> TerminalLine {
        let s = &self.state;
        let row = match index.checked_sub(s.scrollback.len()) {
            None => s.scrollback.get(index),
            Some(i) => s.screen.get(i),
        };
        row.map(runs).unwrap_or_default()
    }

    fn cursor(&self) -> Option<TerminalCursor> {
        let s = &self.state;
        s.cursor_visible.then(|| TerminalCursor {
            col: s.x.min(s.cols - 1) as u16,
            row: s.y as u16,
        })
    }

    fn cursor_position(&self) -> TerminalCursor {
        let s = &self.state;
        TerminalCursor {
            col: s.x.min(s.cols - 1) as u16,
            row: s.y as u16,
        }
    }

    fn take_events(&mut self) -> Vec<TerminalEmulatorEvent> {
        std::mem::take(&mut self.state.events)
    }

    fn modes(&self) -> TerminalModes {
        self.state.modes
    }
}

/// A row as runs, its trailing default blanks left out.
fn runs(row: &Row) -> TerminalLine {
    let end = row
        .iter()
        .rposition(|c| c.ch != ' ' || c.style != TerminalStyle::default())
        .map_or(0, |i| i + 1);
    let mut out: Vec<TerminalRun> = Vec::new();
    for cell in &row[..end] {
        if cell.width == Width::SpacerTail {
            continue;
        }
        match out.last_mut() {
            Some(run) if run.style == cell.style => run.text.push(cell.ch),
            _ => out.push(TerminalRun::new(cell.ch.to_string(), cell.style)),
        }
    }
    TerminalLine::new(out)
}

fn push_scrollback_row(scrollback: &mut VecDeque<Row>, max_scrollback: usize, row: Row) -> Row {
    if max_scrollback == 0 {
        return row;
    }
    let spare = if scrollback.len() == max_scrollback {
        scrollback.pop_front().unwrap_or_default()
    } else {
        Row::new()
    };
    scrollback.push_back(row);
    spare
}

/// Resizes `grid` to `cols` by `rows`, keeping rows up to cursor row `y`.
/// When `scrollback` is `Some`, top rows pushed off the screen go into it.
fn resize_grid(
    grid: &mut Vec<Row>,
    y: &mut usize,
    cols: usize,
    rows: usize,
    mut scrollback: Option<(&mut VecDeque<Row>, usize)>,
) {
    for row in grid.iter_mut() {
        resize_row(row, cols);
    }
    // Shrinking keeps the rows up to the cursor: those above go to the
    // scrollback, as terminals do.
    while grid.len() > rows {
        if *y + 1 < grid.len() && grid.last().is_some_and(is_blank) {
            grid.pop();
        } else {
            let row = grid.remove(0);
            if let Some((history, max)) = &mut scrollback {
                push_scrollback_row(history, *max, row);
            }
            *y = y.saturating_sub(1);
        }
    }
    while grid.len() < rows {
        grid.push(blank(cols, TerminalStyle::default()));
    }
    debug_assert!(
        grid.iter().all(|row| wide_cells_intact(row)),
        "a resize split a wide character"
    );
}

impl State {
    fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.max(1), rows.max(1));
        if cols == self.cols && rows == self.rows {
            return;
        }
        let active_scrollback = self
            .primary
            .is_none()
            .then_some((&mut self.scrollback, self.max_scrollback));
        resize_grid(&mut self.screen, &mut self.y, cols, rows, active_scrollback);
        if let Some((primary, saved)) = &mut self.primary {
            resize_grid(
                primary,
                &mut saved.y,
                cols,
                rows,
                Some((&mut self.scrollback, self.max_scrollback)),
            );
            saved.x = saved.x.min(cols - 1);
            saved.y = saved.y.min(rows - 1);
        }
        self.cols = cols;
        self.rows = rows;
        self.top = 0;
        self.bottom = rows - 1;
        self.x = self.x.min(cols - 1);
        self.y = self.y.min(rows - 1);
        self.wrap_pending = false;
    }

    /// Checks, in debug builds, that row `y` holds no orphaned half of a
    /// wide character.
    fn check_row(&self, y: usize) {
        debug_assert!(
            wide_cells_intact(&self.screen[y]),
            "row {y} splits a wide character: {:?}",
            self.screen[y]
        );
    }

    /// Keeps the departing row and returns a spare one for the screen.
    /// While history is growing there is no spare yet.
    fn push_scrollback(&mut self, row: Row) -> Row {
        if self.primary.is_some() {
            return row;
        }
        push_scrollback_row(&mut self.scrollback, self.max_scrollback, row)
    }

    /// A line feed at the lower margin. Only a region starting at the
    /// top of the primary screen can add a line to history.
    fn scroll_up(&mut self) {
        self.screen[self.top..=self.bottom].rotate_left(1);
        if self.top == 0 {
            let row = std::mem::take(&mut self.screen[self.bottom]);
            self.screen[self.bottom] = self.push_scrollback(row);
        }
        let row = &mut self.screen[self.bottom];
        if row.len() == self.cols {
            row.fill(blank_cell(self.style));
        } else {
            // A row from before a resize may be much wider than the screen.
            *row = blank(self.cols, self.style);
        }
    }

    /// Scrolls the region down `n` rows.
    fn scroll_down(&mut self, n: usize) {
        let region = &mut self.screen[self.top..=self.bottom];
        let n = n.min(region.len());
        region.rotate_right(n);
        for row in &mut region[..n] {
            row.fill(blank_cell(self.style));
        }
    }

    fn linefeed(&mut self) {
        self.wrap_pending = false;
        if self.y == self.bottom {
            self.scroll_up();
        } else if self.y + 1 < self.rows {
            self.y += 1;
        }
    }

    fn goto(&mut self, x: usize, y: usize) {
        self.x = x.min(self.cols - 1);
        self.y = y.min(self.rows - 1);
        self.wrap_pending = false;
    }

    fn erase(&mut self, y: usize, from: usize, to: usize) {
        let to = to.min(self.cols);
        if from >= to {
            return;
        }
        let cell = blank_cell(self.style);
        let row = &mut self.screen[y];
        clear_wide_at(row, from);
        clear_wide_at(row, to);
        row[from..to].fill(cell);
        self.check_row(y);
    }

    fn sgr(&mut self, params: &Params) {
        let mut it = params.iter();
        if params.is_empty() {
            self.style = TerminalStyle::default();
            return;
        }
        while let Some(p) = it.next() {
            let s = &mut self.style;
            match p[0] {
                0 => *s = TerminalStyle::default(),
                1 => s.bold = true,
                2 => s.dim = true,
                3 => s.italic = true,
                4 => s.underline = p.get(1) != Some(&0),
                7 => s.inverse = true,
                8 => s.hidden = true,
                9 => s.strikethrough = true,
                21 | 22 => (s.bold, s.dim) = (false, false),
                23 => s.italic = false,
                24 => s.underline = false,
                27 => s.inverse = false,
                28 => s.hidden = false,
                29 => s.strikethrough = false,
                n @ 30..=37 => s.fg = Some(TerminalColor::Indexed((n - 30) as u8)),
                39 => s.fg = None,
                n @ 40..=47 => s.bg = Some(TerminalColor::Indexed((n - 40) as u8)),
                49 => s.bg = None,
                n @ 90..=97 => s.fg = Some(TerminalColor::Indexed((n - 90 + 8) as u8)),
                n @ 100..=107 => s.bg = Some(TerminalColor::Indexed((n - 100 + 8) as u8)),
                n @ (38 | 48 | 58) => {
                    // `38;5;n` / `38;2;r;g;b`, or the colon forms in one param.
                    let color = match &p[1..] {
                        [] => extended(it.by_ref().map(|v| v[0])),
                        // The colon form may carry a color space id first.
                        [2, _, r, g, b, ..] => extended([2, *r, *g, *b].into_iter()),
                        args => extended(args.iter().copied()),
                    };
                    match (n, color) {
                        (38, Some(c)) => s.fg = Some(c),
                        (48, Some(c)) => s.bg = Some(c),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn set_mode(&mut self, params: &Params, on: bool) {
        for p in params.iter() {
            match p[0] {
                1 => self.modes.application_cursor = on,
                7 => self.auto_wrap = on,
                25 => self.cursor_visible = on,
                2004 => self.modes.bracketed_paste = on,
                47 | 1047 | 1049 => self.alternate(on, p[0] == 1049),
                _ => {}
            }
        }
    }

    fn alternate(&mut self, on: bool, save_cursor: bool) {
        let cursor = Saved {
            x: self.x,
            y: self.y,
            style: self.style,
        };
        match (on, self.primary.take()) {
            (true, None) => {
                let screen = std::mem::replace(
                    &mut self.screen,
                    vec![blank(self.cols, TerminalStyle::default()); self.rows],
                );
                self.primary = Some((screen, cursor));
            }
            (false, Some((screen, saved))) => {
                self.screen = screen;
                if save_cursor {
                    self.goto(saved.x, saved.y);
                    self.style = saved.style;
                }
            }
            (_, primary) => {
                self.primary = primary;
                return;
            }
        }
        // Reset scroll margins to the full screen and clear any pending wrap
        // on buffer switches (matching xterm, VTE and Alacritty), so neither
        // screen leaks scroll regions or wrap state into the other.
        self.top = 0;
        self.bottom = self.rows - 1;
        self.wrap_pending = false;
    }
}

fn is_blank(row: &Row) -> bool {
    row.iter().all(|c| *c == Cell::default())
}

/// `5;n` or `2;r;g;b`.
fn extended(mut p: impl Iterator<Item = u16>) -> Option<TerminalColor> {
    match p.next()? {
        5 => Some(TerminalColor::Indexed(p.next()?.try_into().ok()?)),
        2 => {
            let (r, g, b) = (p.next()?, p.next()?, p.next()?);
            Some(TerminalColor::Rgb(
                r.try_into().ok()?,
                g.try_into().ok()?,
                b.try_into().ok()?,
            ))
        }
        _ => None,
    }
}

/// Parameter `i`, `default` when missing or 0.
fn arg(params: &Params, i: usize, default: usize) -> usize {
    match params.iter().nth(i).map(|p| p[0] as usize) {
        None | Some(0) => default,
        Some(v) => v,
    }
}

impl Perform for State {
    fn print(&mut self, ch: char) {
        let width = ch.width().unwrap_or(0);
        if width == 0 {
            return;
        }
        if self.wrap_pending && self.auto_wrap {
            self.x = 0;
            self.linefeed();
        }
        if width == 2 && self.x + 1 >= self.cols && self.cols > 1 {
            // A wide character that does not fit wraps whole, the last
            // column left as a wrap spacer (a one-column screen, where it
            // never fits, gives it its one cell).
            if !self.auto_wrap {
                return;
            }
            let (x, y) = (self.x, self.y);
            let spacer = Cell {
                width: Width::SpacerHead,
                ..blank_cell(self.style)
            };
            let row = &mut self.screen[y];
            clear_wide_at(row, x);
            row[x] = spacer;
            self.check_row(y);
            self.x = 0;
            self.linefeed();
        }
        let (x, y, style) = (self.x, self.y, self.style);
        let wide = width == 2 && x + 1 < self.cols;
        let row = &mut self.screen[y];
        clear_wide_at(row, x);
        clear_wide_at(row, x + if wide { 2 } else { 1 });
        if wide {
            row[x] = Cell {
                ch,
                width: Width::Wide,
                style,
            };
            row[x + 1] = Cell {
                ch: ' ',
                width: Width::SpacerTail,
                style,
            };
        } else {
            row[x] = Cell {
                ch,
                width: Width::Narrow,
                style,
            };
        }
        self.check_row(y);
        if self.x + width >= self.cols {
            self.x = self.cols - 1;
            self.wrap_pending = true;
        } else {
            self.x += width;
            self.wrap_pending = false;
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.events.push(TerminalEmulatorEvent::Bell),
            0x08 => {
                self.x = self.x.saturating_sub(1);
                self.wrap_pending = false;
            }
            0x09 => {
                self.x = ((self.x / 8 + 1) * 8).min(self.cols - 1);
                self.wrap_pending = false;
            }
            0x0a..=0x0c => self.linefeed(),
            0x0d => {
                self.x = 0;
                self.wrap_pending = false;
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if let [b"0" | b"2", title, ..] = params {
            self.events.push(TerminalEmulatorEvent::Title(
                String::from_utf8_lossy(title).into_owned(),
            ));
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let n = arg(params, 0, 1);
        match (intermediates, action) {
            ([], 'A') => self.goto(self.x, self.y.saturating_sub(n)),
            ([], 'B' | 'e') => self.goto(self.x, self.y + n),
            ([], 'C' | 'a') => self.goto(self.x + n, self.y),
            ([], 'D') => self.goto(self.x.saturating_sub(n), self.y),
            ([], 'E') => self.goto(0, self.y + n),
            ([], 'F') => self.goto(0, self.y.saturating_sub(n)),
            ([], 'G' | '`') => self.goto(n - 1, self.y),
            ([], 'd') => self.goto(self.x, n - 1),
            ([], 'H' | 'f') => self.goto(arg(params, 1, 1) - 1, n - 1),
            ([], 'J') => {
                let (x, y) = (self.x, self.y);
                match arg(params, 0, 0) {
                    0 => {
                        self.erase(y, x, self.cols);
                        for r in y + 1..self.rows {
                            self.erase(r, 0, self.cols);
                        }
                    }
                    1 => {
                        for r in 0..y {
                            self.erase(r, 0, self.cols);
                        }
                        self.erase(y, 0, x + 1);
                    }
                    2 => {
                        for r in 0..self.rows {
                            self.erase(r, 0, self.cols);
                        }
                    }
                    3 => self.scrollback.clear(),
                    _ => {}
                }
            }
            ([], 'K') => {
                let (x, y) = (self.x, self.y);
                match arg(params, 0, 0) {
                    0 => self.erase(y, x, self.cols),
                    1 => self.erase(y, 0, x + 1),
                    2 => self.erase(y, 0, self.cols),
                    _ => {}
                }
            }
            ([], 'X') => {
                let (x, y) = (self.x, self.y);
                self.erase(y, x, x + n);
            }
            ([], '@') => {
                // Cells from the cursor move right; those past the last
                // column (from `cols - n`) are gone.
                let (x, y, cols) = (self.x, self.y, self.cols);
                let n = n.min(cols - x);
                let cell = blank_cell(self.style);
                let row = &mut self.screen[y];
                clear_wide_at(row, x);
                clear_wide_at(row, cols - n);
                row[x..].rotate_right(n);
                row[x..x + n].fill(cell);
                self.check_row(y);
            }
            ([], 'P') => {
                // Cells `x..x + n` are gone; those after them move left.
                let (x, y, cols) = (self.x, self.y, self.cols);
                let n = n.min(cols - x);
                let cell = blank_cell(self.style);
                let row = &mut self.screen[y];
                clear_wide_at(row, x);
                clear_wide_at(row, x + n);
                unmark_wrap_spacer(row);
                row[x..].rotate_left(n);
                row[cols - n..].fill(cell);
                self.check_row(y);
            }
            ([], 'L' | 'M') if (self.top..=self.bottom).contains(&self.y) => {
                let top = self.top;
                self.top = self.y;
                if action == 'L' {
                    self.scroll_down(n);
                } else {
                    self.scroll_up_no_scrollback(n);
                }
                self.top = top;
                self.x = 0;
                self.wrap_pending = false;
            }
            ([], 'S') => self.scroll_up_no_scrollback(n),
            ([], 'T') => self.scroll_down(n),
            ([], 'r') => {
                let top = arg(params, 0, 1) - 1;
                let bottom = arg(params, 1, self.rows).min(self.rows) - 1;
                if top < bottom {
                    self.top = top;
                    self.bottom = bottom;
                    self.goto(0, 0);
                }
            }
            ([], 'm') => self.sgr(params),
            ([b'?'], 'h' | 'l') => self.set_mode(params, action == 'h'),
            ([], 'n') if arg(params, 0, 0) == 6 => {
                let reply = format!("\x1b[{};{}R", self.y + 1, self.x.min(self.cols - 1) + 1);
                self.events
                    .push(TerminalEmulatorEvent::Reply(reply.into_bytes()));
            }
            ([], 'n') if arg(params, 0, 0) == 5 => {
                self.events
                    .push(TerminalEmulatorEvent::Reply(b"\x1b[0n".to_vec()));
            }
            ([], 'c') if arg(params, 0, 0) == 0 => {
                // A VT220 with no options.
                self.events
                    .push(TerminalEmulatorEvent::Reply(b"\x1b[?62;22c".to_vec()));
            }
            ([], 's') => self.save(),
            ([], 'u') => self.restore(),
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            return;
        }
        match (intermediates, byte) {
            ([], b'7') => self.save(),
            ([], b'8') => self.restore(),
            ([], b'D') => self.linefeed(),
            ([], b'E') => {
                self.x = 0;
                self.linefeed();
            }
            ([], b'M') => {
                self.wrap_pending = false;
                if self.y == self.top {
                    self.scroll_down(1);
                } else {
                    self.y = self.y.saturating_sub(1);
                }
            }
            ([], b'c') => {
                let (cols, rows, max) = (self.cols, self.rows, self.max_scrollback);
                let events = std::mem::take(&mut self.events);
                *self = VtEmulator::new(TerminalSize::new(cols as u16, rows as u16), max).state;
                self.events = events;
            }
            _ => {}
        }
    }
}

impl State {
    /// Lines that leave the region by deleting are gone, not scrollback.
    fn scroll_up_no_scrollback(&mut self, n: usize) {
        let region = &mut self.screen[self.top..=self.bottom];
        let n = n.min(region.len());
        region.rotate_left(n);
        let kept = region.len() - n;
        for row in &mut region[kept..] {
            row.fill(blank_cell(self.style));
        }
    }

    fn save(&mut self) {
        self.saved = Saved {
            x: self.x,
            y: self.y,
            style: self.style,
        };
    }

    fn restore(&mut self) {
        let saved = self.saved;
        self.goto(saved.x, saved.y);
        self.style = saved.style;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(cols: u16, rows: u16) -> VtEmulator {
        VtEmulator::new(TerminalSize::new(cols, rows), 100)
    }

    fn screen(t: &VtEmulator) -> Vec<String> {
        let first = t.line_count() - t.state.rows;
        (first..t.line_count()).map(|i| t.line(i).text()).collect()
    }

    #[test]
    fn full_scrollback_reuses_the_oldest_row_and_handles_a_new_width() {
        let mut t = VtEmulator::new(TerminalSize::new(4, 2), 1);
        t.feed("中\r\nB\r\nC".as_bytes());
        let oldest = t.state.scrollback[0].as_ptr();
        t.feed(b"\r\n");
        assert_eq!(t.state.screen[1].as_ptr(), oldest);
        assert_eq!(t.line(0).text(), "B");
        assert_eq!(screen(&t), ["C", ""]);
        t.resize(TerminalSize::new(6, 2));
        t.feed(b"D\r\n123456");
        assert_eq!(screen(&t), ["D", "123456"]);
        assert_eq!(t.line(0).text(), "C");
    }

    #[test]
    fn scrolling_a_region_keeps_its_neighbours_and_the_erase_background() {
        let mut t = term(4, 5);
        t.feed(b"A\r\nB\r\nC\r\nD\r\nE");
        t.feed(b"\x1b[2;4r\x1b[44;1m\x1b[2S");
        assert_eq!(screen(&t), ["A", "D", "    ", "    ", "E"]);
        let blank = t.state.screen[2][0];
        assert_eq!(blank.style.bg, Some(TerminalColor::Indexed(4)));
        assert!(!blank.style.bold);
        t.feed(b"\x1b[0m\x1b[99T");
        assert_eq!(screen(&t), ["A", "", "", "", "E"]);
        assert_eq!(t.line_count(), 5);
    }

    #[test]
    #[ignore]
    fn bench_terminal_output() {
        let mut t = term(120, 40);
        let text = b"12:34:56 request completed\r\n".repeat(100_000);
        t.feed(&text[..5_000]);
        let start = std::time::Instant::now();
        t.feed(&text);
        eprintln!("feed 100000: {:?}", start.elapsed());
        assert_eq!(t.line(0).text(), "12:34:56 request completed");
    }

    #[test]
    fn prints_wraps_and_scrolls_into_scrollback() {
        let mut t = term(4, 2);
        t.feed(b"abcdef\r\nxy");
        assert_eq!(screen(&t), ["ef", "xy"]);
        assert_eq!(t.line(0).text(), "abcd");
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 2, row: 1 }));
    }

    #[test]
    fn colors_and_styles() {
        let mut t = term(10, 1);
        t.feed(b"\x1b[1;31mA\x1b[38;5;200mB\x1b[38;2;1;2;3mC\x1b[0mD");
        let runs = t.line(0).runs;
        assert_eq!(runs[0].style.fg, Some(TerminalColor::Indexed(1)));
        assert!(runs[0].style.bold);
        assert_eq!(runs[1].style.fg, Some(TerminalColor::Indexed(200)));
        assert_eq!(runs[2].style.fg, Some(TerminalColor::Rgb(1, 2, 3)));
        assert_eq!(runs[3].style, TerminalStyle::default());
    }

    #[test]
    fn extended_colors_consume_only_their_arguments() {
        let mut t = term(10, 1);
        t.feed(b"\x1b[32;44;4mA\x1b[58;2;255;0;0mB\x1b[58;5;7mC\x1b[58;5;31mD");
        t.feed(b"\x1b[38;5;300mE\x1b[48;2;300;0;0mF\x1b[38;2;255;0mG\x1b[48;5mH");
        t.feed(b"\x1b[38;0;1mI\x1b[38:2:0:255:0:0::mJ");
        let runs = t.line(0).runs;
        assert_eq!(runs[0].text, "ABCDEFGH");
        assert!(runs[1].style.bold);
        assert_eq!(runs[1].style.fg, runs[0].style.fg);
        assert_eq!(runs[2].style.fg, Some(TerminalColor::Rgb(255, 0, 0)));
    }

    #[test]
    fn cursor_moves_and_erases() {
        let mut t = term(5, 2);
        t.feed(b"hello\r\nworld\x1b[1;3H\x1b[K\x1b[2;2H\x1b[1P");
        assert_eq!(screen(&t), ["he", "wrld"]);
    }

    #[test]
    fn alternate_screen_restores_the_primary() {
        let mut t = term(5, 2);
        t.feed(b"shell\x1b[?1049h\x1b[2Jvim\x1b[?1049l");
        assert_eq!(screen(&t)[0], "shell");
    }

    #[test]
    fn exiting_alternate_screen_resets_scroll_region_and_restores_scrollback() {
        let mut t = term(6, 4);
        t.feed(b"row0\r\nrow1\r\nrow2");
        t.feed(b"\x1b[?1049h\x1b[2;3r\x1b[?1049l");
        t.feed(b"\r\nrow3\r\nrow4\r\nrow5");
        assert_eq!(screen(&t), ["row2", "row3", "row4", "row5"]);
        assert_eq!(t.line_count(), 6);
        assert_eq!(t.line(0).text(), "row0");
        assert_eq!(t.line(1).text(), "row1");
    }

    #[test]
    fn exiting_alternate_screen_1047_resets_scroll_region_and_wrap_pending() {
        let mut t = term(4, 4);
        t.feed(b"a0\r\na1\r\na2\r\na3");
        // Enter via ?1047h, set a restricted scroll region, leave wrap_pending
        // set at the end of row 1, then leave via ?1047l (no cursor restore).
        t.feed(b"\x1b[?1047h\x1b[2;3r\x1b[2;1HWXYZ\x1b[?1047l");
        // wrap_pending must be cleared so printing stays on row 1 column 3.
        t.feed(b"!");
        assert_eq!(screen(&t), ["a0", "a1 !", "a2", "a3"]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 3, row: 1 }));
        // Scroll margins must be back to full screen so row 0 scrolls into
        // scrollback once output reaches the bottom.
        t.feed(b"\r\n\n\na4");
        assert_eq!(screen(&t), ["a1 !", "a2", "a3", "a4"]);
        assert_eq!(t.line_count(), 5);
        assert_eq!(t.line(0).text(), "a0");
    }

    #[test]
    fn entering_alternate_screen_clears_wrap_pending_and_scroll_region() {
        // Pending wrap at the end of a primary row does not leak into the
        // alternate screen.
        let mut t = term(4, 2);
        t.feed(b"abcd\x1b[?1049hX");
        assert_eq!(screen(&t), ["   X", ""]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 3, row: 0 }));
        t.feed(b"\x1b[?1049l");
        assert_eq!(screen(&t), ["abcd", ""]);

        // A scroll region set on the primary screen does not leak into the
        // alternate screen.
        let mut t = term(6, 4);
        t.feed(b"\x1b[2;3r\x1b[?1049h");
        t.feed(b"a0\r\na1\r\na2\r\na3\r\na4");
        assert_eq!(screen(&t), ["a1", "a2", "a3", "a4"]);
        assert_eq!(t.line_count(), 4);
    }

    #[test]
    fn shrinking_on_alternate_screen_preserves_primary_rows_and_scrollback() {
        let mut t = term(6, 10);
        t.feed(b"row0\r\nrow1\r\nrow2\r\nrow3\r\nrow4\r\nrow5\r\nrow6\r\nrow7\r\nrow8\r\nrow9");
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 4, row: 9 }));

        t.feed(b"\x1b[?1049h");
        t.feed(b"alt0\r\nalt1\r\nalt2\r\nalt3\r\nalt4\r\nalt5\r\nalt6\r\nalt7\r\nalt8\r\nalt9");
        t.resize(TerminalSize::new(6, 4));

        // While on the alternate screen, its own departing rows stay out of
        // scrollback while the primary screen's top rows move into scrollback.
        assert_eq!(screen(&t), ["alt6", "alt7", "alt8", "alt9"]);
        assert_eq!(t.line_count(), 10);
        let history: Vec<String> = (0..6).map(|i| t.line(i).text()).collect();
        assert_eq!(history, ["row0", "row1", "row2", "row3", "row4", "row5"]);

        t.feed(b"\x1b[?1049l");
        assert_eq!(screen(&t), ["row6", "row7", "row8", "row9"]);
        assert_eq!(t.line_count(), 10);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 4, row: 3 }));
        t.feed(b"!");
        assert_eq!(screen(&t), ["row6", "row7", "row8", "row9!"]);
    }

    #[test]
    fn shrinking_on_alternate_screen_pops_trailing_blanks_before_scrolling_primary() {
        let mut t = term(6, 8);
        t.feed(b"row0\r\nrow1\r\nrow2");
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 4, row: 2 }));

        t.feed(b"\x1b[?1049h");
        // Shrinking to 5 rows only drops trailing blank rows below saved.y.
        t.resize(TerminalSize::new(6, 5));
        assert_eq!(t.line_count(), 5);

        // Shrinking further to 2 rows drops the remaining blanks first, then
        // moves only row0 into scrollback and decrements saved.y by 1.
        t.resize(TerminalSize::new(6, 2));
        t.feed(b"\x1b[?1049l");
        assert_eq!(screen(&t), ["row1", "row2"]);
        assert_eq!(t.line_count(), 3);
        assert_eq!(t.line(0).text(), "row0");
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 4, row: 1 }));
    }

    #[test]
    fn shrinking_on_alternate_screen_clamps_saved_cursor_and_respects_bounds() {
        // Narrowing + shrinking then growing keeps saved.x/saved.y clamped to
        // the intermediate minimum and keeps wide cells intact.
        let mut t = term(8, 6);
        t.feed("abcdef\r\n中文字\r\n123456".as_bytes());
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 6, row: 2 }));
        t.feed(b"\x1b[?1049h");
        t.resize(TerminalSize::new(3, 2));
        t.resize(TerminalSize::new(8, 4));
        t.feed(b"\x1b[?1049l");
        assert_eq!(after(&mut t, ""), ["中", "123", "", ""]);
        assert_eq!(t.line_count(), 5);
        assert_eq!(t.line(0).text(), "abc");
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 2, row: 1 }));

        // Minimal / zero row resize clamps cleanly to a 1-row screen.
        let mut t = term(6, 5);
        t.feed(b"r0\r\nr1\r\nr2\r\nr3\r\nr4");
        t.feed(b"\x1b[?1049h");
        t.resize(TerminalSize::new(6, 0));
        t.feed(b"\x1b[?1049l");
        assert_eq!(screen(&t), ["r4"]);
        assert_eq!(t.line_count(), 5);
        let history: Vec<String> = (0..4).map(|i| t.line(i).text()).collect();
        assert_eq!(history, ["r0", "r1", "r2", "r3"]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 2, row: 0 }));

        // Respects max_scrollback cap and zero scrollback.
        let mut t = VtEmulator::new(TerminalSize::new(6, 4), 1);
        t.feed(b"a\r\nb\r\nc\r\nd\x1b[?1049h");
        t.resize(TerminalSize::new(6, 2));
        t.feed(b"\x1b[?1049l");
        assert_eq!(screen(&t), ["c", "d"]);
        assert_eq!(t.line_count(), 3);
        assert_eq!(t.line(0).text(), "b");

        let mut t = VtEmulator::new(TerminalSize::new(6, 4), 0);
        t.feed(b"a\r\nb\r\nc\r\nd\x1b[?1049h");
        t.resize(TerminalSize::new(6, 2));
        t.feed(b"\x1b[?1049l");
        assert_eq!(screen(&t), ["c", "d"]);
        assert_eq!(t.line_count(), 2);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 1, row: 1 }));
    }

    #[test]
    fn shrinking_on_alternate_screen_1047_preserves_primary_rows() {
        let mut t = term(6, 5);
        t.feed(b"r0\r\nr1\r\nr2\r\nr3\r\nr4");
        t.feed(b"\x1b[?1047h\x1b[1;2H");
        t.resize(TerminalSize::new(6, 2));
        t.feed(b"\x1b[?1047l");
        assert_eq!(screen(&t), ["r3", "r4"]);
        assert_eq!(t.line_count(), 5);
        let history: Vec<String> = (0..3).map(|i| t.line(i).text()).collect();
        assert_eq!(history, ["r0", "r1", "r2"]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 1, row: 0 }));
    }

    #[test]
    fn insert_line_clears_wrap_pending() {
        let mut t = term(4, 3);
        t.feed(b"abcd\x1b[LX");
        assert_eq!(screen(&t), ["X", "abcd", ""]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 1, row: 0 }));
    }

    #[test]
    fn delete_line_clears_wrap_pending() {
        let mut t = term(4, 3);
        t.feed(b"abcd\x1b[MX");
        assert_eq!(screen(&t), ["X", "", ""]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 1, row: 0 }));
    }

    #[test]
    fn reverse_index_clears_wrap_pending() {
        // Moving up within the screen.
        let mut t = term(4, 3);
        t.feed(b"\r\nabcd\x1bMX");
        assert_eq!(screen(&t), ["   X", "abcd", ""]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 3, row: 0 }));

        // At the top margin, scrolling down also clears wrap_pending.
        let mut t = term(4, 3);
        t.feed(b"abcd\x1bMX");
        assert_eq!(screen(&t), ["   X", "abcd", ""]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 3, row: 0 }));
    }

    #[test]
    fn tab_clears_wrap_pending() {
        let mut t = term(4, 2);
        t.feed(b"abcd\tX");
        assert_eq!(screen(&t), ["abcX", ""]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 3, row: 0 }));
    }

    #[test]
    fn sgr_preserves_wrap_pending() {
        let mut t = term(4, 2);
        t.feed(b"abcd\x1b[31mX");
        assert_eq!(screen(&t), ["abcd", "X"]);
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 1, row: 1 }));
    }

    #[test]
    fn wide_characters_take_two_cells() {
        let mut t = term(4, 1);
        t.feed("中文".as_bytes());
        assert_eq!(t.line(0).text(), "中文");
        assert_eq!(t.cursor(), Some(TerminalCursor { col: 3, row: 0 }));
    }

    #[test]
    fn a_wide_character_in_a_one_column_screen_takes_its_one_cell() {
        let mut t = term(1, 2);
        t.feed("中a⏳".as_bytes());
        assert_eq!(screen(&t), ["a", "⏳"]);
        assert_eq!(t.line(0).text(), "中");
    }

    #[test]
    fn answers_cursor_queries_and_reports_titles() {
        let mut t = term(5, 2);
        t.feed(b"\x1b]0;hi\x07ab\x1b[6n\x07");
        assert_eq!(
            t.take_events(),
            [
                TerminalEmulatorEvent::Title("hi".into()),
                TerminalEmulatorEvent::Reply(b"\x1b[1;3R".to_vec()),
                TerminalEmulatorEvent::Bell,
            ]
        );
    }

    #[test]
    fn unsupported_csi_intermediates_leave_the_terminal_unchanged() {
        let mut t = term(8, 5);
        t.feed(b"first\r\nsecond\r\nthird\r\nfourth\r\nlast\x1b[s");
        let saved = t.cursor();
        t.feed(b"\x1b[2;4r\x1b[3;2H\x1b[1;31m");
        let cursor = t.cursor();
        let style = t.state.style;
        let cells = t.state.screen.clone();

        for (prefix, intermediate) in [
            (">", ""),
            ("<", ""),
            ("=", ""),
            ("?", ""),
            ("", "$"),
            ("", " "),
            ("", "!"),
            ("?", " "),
        ] {
            let mut check = |params: &str, action: char| {
                let csi = format!("\x1b[{prefix}{params}{intermediate}{action}");
                t.feed(csi.as_bytes());
                assert_eq!(t.cursor(), cursor, "{csi:?}");
                assert_eq!(t.state.style, style, "{csi:?}");
                assert_eq!((t.state.top, t.state.bottom), (1, 3), "{csi:?}");
                assert_eq!(t.state.screen, cells, "{csi:?}");
                assert_eq!(t.modes(), TerminalModes::default(), "{csi:?}");
                assert!(t.state.auto_wrap, "{csi:?}");
                assert!(t.take_events().is_empty(), "{csi:?}");
            };
            for action in "@ABCDEFGHJKLMPSTX`acdefmrsu".chars() {
                check("", action);
            }
            check("5", 'n');
            check("6", 'n');
            if (prefix, intermediate) != ("?", "") {
                check("1;2004", 'h');
                check("7;25", 'l');
            }
        }

        t.state.esc_dispatch(&[], true, b'7');
        t.feed(b"\x1b[u");
        assert_eq!(t.cursor(), saved);
        assert_eq!(t.state.style, TerminalStyle::default());
    }

    #[test]
    fn modes() {
        let mut t = term(5, 2);
        t.feed(b"\x1b[?1h\x1b[?2004h\x1b[?25l");
        assert!(t.modes().application_cursor && t.modes().bracketed_paste);
        assert_eq!(t.cursor(), None);
    }

    /// The screen's text after `bytes`, each row checked for orphaned
    /// halves of wide characters.
    fn after(t: &mut VtEmulator, bytes: &str) -> Vec<String> {
        t.feed(bytes.as_bytes());
        for row in &t.state.screen {
            assert!(wide_cells_intact(row), "{bytes:?} split {row:?}");
        }
        screen(t)
    }

    fn widths(t: &VtEmulator, y: usize) -> Vec<Width> {
        t.state.screen[y].iter().map(|c| c.width).collect()
    }

    #[test]
    fn a_cell_is_the_size_of_a_character_and_a_style() {
        assert_eq!(
            std::mem::size_of::<Cell>(),
            std::mem::size_of::<(char, TerminalStyle)>()
        );
    }

    #[test]
    fn overwriting_either_half_of_a_wide_character_blanks_the_other() {
        // The left half.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[1Ga"), ["a 文"]);
        // The right half.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[2Gb"), [" b文"]);
        // A wide character over the right half of one and the left of
        // the next.
        let mut t = term(6, 1);
        assert_eq!(after(&mut t, "中文\x1b[2G字"), [" 字"]);
        assert_eq!(
            widths(&t, 0),
            [
                Width::Narrow,
                Width::Wide,
                Width::SpacerTail,
                Width::Narrow,
                Width::Narrow,
                Width::Narrow
            ]
        );
        // An emoji over the right half of another.
        assert_eq!(after(&mut term(6, 1), "😀😀\x1b[2G🎉"), [" 🎉"]);
    }

    #[test]
    fn erasing_either_half_of_a_wide_character_erases_it_whole() {
        // ECH on the right half, then on the left half.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[2G\x1b[X"), ["  文"]);
        assert_eq!(after(&mut term(6, 1), "中文\x1b[3G\x1b[X"), ["中"]);
        // EL to the end from a right half, and to the cursor on a left half.
        assert_eq!(after(&mut term(6, 1), "😀x\x1b[2G\x1b[K"), [""]);
        assert_eq!(after(&mut term(6, 1), "a中b\x1b[2G\x1b[1K"), ["   b"]);
        // ED below from a right half.
        assert_eq!(after(&mut term(4, 2), "中\x1b[2G\x1b[J"), ["", ""]);
    }

    #[test]
    fn inserting_cells_shifts_a_wide_character_whole_or_blanks_it() {
        // At the left half, the character moves right whole.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[1G\x1b[@"), [" 中文"]);
        // At the right half, the cursor splits it.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[2G\x1b[@"), ["   文"]);
        // A character half pushed past the last column goes whole.
        assert_eq!(after(&mut term(5, 1), "a中文\x1b[1G\x1b[@"), [" a中"]);
    }

    #[test]
    fn deleting_cells_shifts_a_wide_character_whole_or_blanks_it() {
        // At the right half.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[2G\x1b[P"), [" 文"]);
        // Only the left half.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[1G\x1b[P"), [" 文"]);
        // Both halves.
        assert_eq!(after(&mut term(6, 1), "中文\x1b[1G\x1b[2P"), ["文"]);
        // A wide character after the deleted cells moves left whole.
        assert_eq!(after(&mut term(6, 1), "ab😀\x1b[1G\x1b[P"), ["b😀"]);
    }

    #[test]
    fn a_wide_character_that_wraps_leaves_a_spacer_in_the_last_column() {
        let mut t = term(3, 2);
        assert_eq!(after(&mut t, "ab中"), ["ab", "中"]);
        assert_eq!(widths(&t, 0)[2], Width::SpacerHead);
        // Deleting cells before it moves it out of the last column, where
        // it is a plain blank.
        assert_eq!(after(&mut t, "\x1b[1;1H\x1b[P"), ["b", "中"]);
        assert_eq!(widths(&t, 0), [Width::Narrow; 3]);
    }

    #[test]
    fn resizing_blanks_a_wide_character_the_edge_cuts() {
        let mut t = term(4, 1);
        t.feed("a中".as_bytes());
        t.resize(TerminalSize::new(2, 1));
        assert_eq!(after(&mut t, ""), ["a"]);

        // A wrap's spacer is a plain blank once the row widens.
        let mut t = term(3, 2);
        t.feed("ab中".as_bytes());
        t.resize(TerminalSize::new(5, 2));
        assert_eq!(after(&mut t, ""), ["ab", "中"]);
        assert_eq!(widths(&t, 0), [Width::Narrow; 5]);
    }
}
