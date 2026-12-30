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

//! Canvas row painting from `alacritty_terminal` cells via `maka_process::terminal::display::View`.

use super::terminal_query::{GridPos, GridSelection, SearchMatch};
use maka_plugin_core::terminal::display::Color;
use maka_process::terminal::display::{CellFlags as Flags, View};
use nsh_base::TerminalPalette;
use nsh_core::canvas::{CanvasFont, CanvasOp, CanvasTextAlign, CanvasTextBaseline};
use nsh_core::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub(super) fn from_hsla(h: Hsla) -> Self {
        let rgba = Rgba::from(h);
        Self {
            r: (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            g: (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            b: (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        }
    }

    pub(super) fn to_hsla(self, alpha: f32) -> Hsla {
        let rgba: Rgba =
            nsh_core::color::rgb(((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32);
        let mut h: Hsla = rgba.into();
        h.a *= alpha;
        h
    }

    pub(super) fn blend(self, other: Self, t: f32) -> Self {
        let mix = |a: u8, b: u8| -> u8 {
            ((a as f32) * (1.0 - t) + (b as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
        }
    }

    fn luma(self) -> f32 {
        0.2126 * (self.r as f32 / 255.0)
            + 0.7152 * (self.g as f32 / 255.0)
            + 0.0722 * (self.b as f32 / 255.0)
    }
}

pub(super) fn parse_hex(s: &str) -> Option<Rgb> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Rgb {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ThemeColors {
    pub fg: Rgb,
    pub bg: Rgb,
    pub ansi: [Rgb; 16],
    pub accent: Rgb,
    pub selection_bg: Rgb,
    pub match_bg: Rgb,
    pub current_match_bg: Rgb,
    pub match_fg: Rgb,
    pub light_mode: bool,
}

impl ThemeColors {
    pub(super) fn from_palette(
        palette: &TerminalPalette,
        accent_hex: Option<&str>,
        selection_hex: Option<&str>,
    ) -> Self {
        let fg = palette.foreground.map(Rgb::from_hsla).unwrap_or(Rgb {
            r: 226,
            g: 230,
            b: 235,
        });
        let bg = palette.background.map(Rgb::from_hsla).unwrap_or(Rgb {
            r: 20,
            g: 22,
            b: 26,
        });
        let light_mode = bg.luma() > fg.luma();
        let mut ansi = default_ansi(light_mode);
        if let Some(src) = palette.ansi {
            for (i, &c) in src.0.iter().enumerate() {
                ansi[i] = Rgb::from_hsla(c);
            }
        }
        let accent = accent_hex.and_then(parse_hex).unwrap_or(Rgb {
            r: 0x47,
            g: 0xa3,
            b: 0xe2,
        });
        let selection_bg = selection_hex.and_then(parse_hex).unwrap_or_else(|| {
            if light_mode {
                bg.blend(accent, 0.24)
            } else {
                bg.blend(accent, 0.34)
            }
        });
        let match_bg = if light_mode {
            Rgb {
                r: 0xf4,
                g: 0xe2,
                b: 0x99,
            }
        } else {
            Rgb {
                r: 0x5c,
                g: 0x4f,
                b: 0x16,
            }
        };
        let current_match_bg = accent;
        let match_fg = if current_match_bg.luma() > 0.55 {
            Rgb {
                r: 0x12,
                g: 0x14,
                b: 0x18,
            }
        } else {
            Rgb {
                r: 0xff,
                g: 0xff,
                b: 0xff,
            }
        };
        Self {
            fg,
            bg,
            ansi,
            accent,
            selection_bg,
            match_bg,
            current_match_bg,
            match_fg,
            light_mode,
        }
    }
}

fn default_ansi(light: bool) -> [Rgb; 16] {
    if light {
        [
            Rgb {
                r: 0x1c,
                g: 0x1e,
                b: 0x22,
            },
            Rgb {
                r: 0xc2,
                g: 0x2b,
                b: 0x3b,
            },
            Rgb {
                r: 0x12,
                g: 0x63,
                b: 0x33,
            },
            Rgb {
                r: 0x99,
                g: 0x5d,
                b: 0x00,
            },
            Rgb {
                r: 0x19,
                g: 0x68,
                b: 0xc2,
            },
            Rgb {
                r: 0x80,
                g: 0x35,
                b: 0x99,
            },
            Rgb {
                r: 0x07,
                g: 0x68,
                b: 0x65,
            },
            Rgb {
                r: 0x6b,
                g: 0x72,
                b: 0x80,
            },
            Rgb {
                r: 0x6b,
                g: 0x72,
                b: 0x80,
            },
            Rgb {
                r: 0xa8,
                g: 0x20,
                b: 0x31,
            },
            Rgb {
                r: 0x08,
                g: 0x73,
                b: 0x42,
            },
            Rgb {
                r: 0x88,
                g: 0x54,
                b: 0x00,
            },
            Rgb {
                r: 0x12,
                g: 0x5f,
                b: 0xc0,
            },
            Rgb {
                r: 0x9b,
                g: 0x32,
                b: 0x80,
            },
            Rgb {
                r: 0x00,
                g: 0x6e,
                b: 0x79,
            },
            Rgb {
                r: 0xf5,
                g: 0xf6,
                b: 0xf8,
            },
        ]
    } else {
        [
            Rgb {
                r: 0x2a,
                g: 0x2e,
                b: 0x36,
            },
            Rgb {
                r: 0xf0,
                g: 0x71,
                b: 0x78,
            },
            Rgb {
                r: 0xa3,
                g: 0xd7,
                b: 0xa5,
            },
            Rgb {
                r: 0xf2,
                g: 0xc9,
                b: 0x7d,
            },
            Rgb {
                r: 0x7c,
                g: 0xb7,
                b: 0xff,
            },
            Rgb {
                r: 0xcf,
                g: 0x9e,
                b: 0xe8,
            },
            Rgb {
                r: 0x8d,
                g: 0xd7,
                b: 0xd2,
            },
            Rgb {
                r: 0xc5,
                g: 0xca,
                b: 0xd3,
            },
            Rgb {
                r: 0x7c,
                g: 0x84,
                b: 0x91,
            },
            Rgb {
                r: 0xff,
                g: 0x99,
                b: 0x99,
            },
            Rgb {
                r: 0xb3,
                g: 0xe5,
                b: 0xb0,
            },
            Rgb {
                r: 0xf2,
                g: 0xcf,
                b: 0x86,
            },
            Rgb {
                r: 0x9c,
                g: 0xbd,
                b: 0xff,
            },
            Rgb {
                r: 0xdf,
                g: 0xb6,
                b: 0xf4,
            },
            Rgb {
                r: 0xa6,
                g: 0xe8,
                b: 0xe3,
            },
            Rgb {
                r: 0xf2,
                g: 0xf4,
                b: 0xf8,
            },
        ]
    }
}

fn xterm_256(index: u8, ansi: &[Rgb; 16]) -> Rgb {
    if index < 16 {
        return ansi[index as usize];
    }
    if index >= 232 {
        let v = 8 + (index - 232) * 10;
        return Rgb { r: v, g: v, b: v };
    }
    let idx = index - 16;
    let r = idx / 36;
    let g = (idx % 36) / 6;
    let b = idx % 6;
    let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
    Rgb {
        r: level(r),
        g: level(g),
        b: level(b),
    }
}

fn ansi_white_index(color: Color) -> Option<u16> {
    match color {
        Color::Indexed(7) | Color::Named(7) => Some(7),
        Color::Indexed(15) | Color::Named(15) => Some(15),
        _ => None,
    }
}

fn resolve_color(view: View<'_>, theme: &ThemeColors, color: Color) -> Option<Rgb> {
    let idx = match color {
        Color::Rgb([r, g, b]) => return Some(Rgb { r, g, b }),
        Color::Indexed(i) => u16::from(i),
        Color::Named(i) => i,
    };
    if let Some([r, g, b]) = view.palette(idx) {
        return Some(Rgb { r, g, b });
    }
    match idx {
        0..=255 => Some(xterm_256(idx as u8, &theme.ansi)),
        256 | 267 => Some(theme.fg),
        257 => None,
        258 => Some(theme.accent),
        259..=266 => Some(xterm_256((idx - 259) as u8, &theme.ansi).blend(theme.bg, 0.35)),
        268 => Some(theme.fg.blend(theme.bg, 0.4)),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Metrics {
    pub font: String,
    pub bold: String,
    pub italic: String,
    pub bold_italic: String,
    pub cell_w: f32,
    pub advance: f32,
    pub line_h: f32,
    pub baseline: f32,
    pub font_size: f32,
}

impl Metrics {
    pub(super) fn font_for(&self, bold: bool, italic: bool) -> &str {
        match (bold, italic) {
            (false, false) => &self.font,
            (true, false) => &self.bold,
            (false, true) => &self.italic,
            (true, true) => &self.bold_italic,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TextRun {
    pub col: u16,
    pub cells: u16,
    pub text: String,
    pub fg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub centred: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum UnderlineKind {
    Strike = 0,
    Single = 1,
    Double = 2,
    Dotted = 3,
    Dashed = 4,
    Curl = 5,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decoration {
    pub col: u16,
    pub cells: u16,
    pub color: Rgb,
    pub underline: UnderlineKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BoxChar {
    pub col: u16,
    pub c: char,
    pub color: Rgb,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RowPaint {
    pub bgs: Vec<(u16, u16, Rgb)>,
    pub texts: Vec<TextRun>,
    pub decorations: Vec<Decoration>,
    pub boxes: Vec<BoxChar>,
    pub dim_overlay: bool,
    pub plain_text: String,
}

impl RowPaint {
    pub(super) fn draws_as(&self, other: &Self) -> bool {
        self == other
    }
}

pub(super) struct RowHighlight<'a> {
    pub selection: Option<GridSelection>,
    pub matches: &'a [SearchMatch],
    pub current_match: Option<usize>,
    pub hovered_link: Option<&'a [(usize, u16, u16)]>,
    pub find_active: bool,
}

pub(super) fn build_row_paint(
    view: View<'_>,
    line: usize,
    theme: &ThemeColors,
    hl: &RowHighlight<'_>,
) -> RowPaint {
    let cols = view.size().cols();
    if line >= view.line_count() || cols == 0 {
        return RowPaint::default();
    }
    let sel_range = hl.selection.and_then(|s| s.line_range(line, cols));
    let mut paint = RowPaint {
        dim_overlay: hl.find_active,
        ..RowPaint::default()
    };

    let mut next_match = hl.matches.partition_point(|m| m.end.line < line);
    let current = hl.current_match.and_then(|idx| hl.matches.get(idx));
    let link_ranges: Vec<(u16, u16)> = hl
        .hovered_link
        .map(|spans| {
            spans
                .iter()
                .filter(|&&(l, _, _)| l == line)
                .map(|&(_, sc, ec)| (sc, ec))
                .collect()
        })
        .unwrap_or_default();

    let mut scratch = String::new();
    view.visit_line_cells(line, &mut scratch, |col, width, grapheme, style| {
        let flags = Flags::from_bits_retain(style.flags);
        let inverse = flags.contains(Flags::INVERSE);
        let mut bg = resolve_color(view, theme, style.background);
        let mut fg = resolve_color(view, theme, style.foreground).unwrap_or(theme.fg);
        if inverse {
            let old_fg = fg;
            fg = bg.unwrap_or(theme.bg);
            bg = Some(old_fg);
        }
        // Only darken light-on-light foreground in Light Mode: handles both SGR 37/97 on
        // light backgrounds AND SGR 7;97 (inverse bright white on default light bg where
        // ansi[15] matches theme.bg), while preserving white text on dark/colored backgrounds.
        if theme.light_mode {
            let effective_bg = bg.unwrap_or(theme.bg);
            let white_fg = if inverse {
                ansi_white_index(style.background)
            } else {
                ansi_white_index(style.foreground)
            };
            if let Some(idx) = white_fg
                && effective_bg.luma() > 0.62
            {
                fg = if idx == 7 { theme.ansi[8] } else { theme.fg };
            } else if inverse
                && effective_bg.luma() > 0.62
                && fg.luma() > 0.62
                && (fg.luma() - effective_bg.luma()).abs() < 0.25
            {
                fg = theme.fg;
            }
        }
        if flags.contains(Flags::DIM) {
            fg = fg.blend(bg.unwrap_or(theme.bg), 0.38);
        }

        let in_selection = sel_range.is_some_and(|(sc, ec)| col < ec && col + width > sc);
        let pos = GridPos { line, col };
        while hl.matches.get(next_match).is_some_and(|m| m.end <= pos) {
            next_match += 1;
        }
        let match_state = hl
            .matches
            .get(next_match)
            .filter(|m| m.contains(&pos))
            .map(|_| current.is_some_and(|m| m.contains(&pos)));
        let in_link = link_ranges
            .iter()
            .any(|&(sc, ec)| col < ec && col + width > sc);

        // Apply find-mode dimming to non-matching cells so matches pop cleanly.
        if hl.find_active && match_state.is_none() && !in_selection {
            fg = fg.blend(theme.bg, 0.45);
            if let Some(b) = bg {
                bg = Some(b.blend(theme.bg, 0.45));
            }
        }

        if let Some(is_cur) = match_state {
            bg = Some(if is_cur {
                theme.current_match_bg
            } else {
                theme.match_bg
            });
            if is_cur {
                fg = theme.match_fg;
            }
        } else if in_selection {
            bg = Some(theme.selection_bg);
        }

        if let Some(b) = bg
            && b != theme.bg
        {
            if let Some(last) = paint.bgs.last_mut()
                && last.0 + last.1 == col
                && last.2 == b
            {
                last.1 += width;
            } else {
                paint.bgs.push((col, width, b));
            }
        }

        let bold = flags.contains(Flags::BOLD);
        let italic = flags.contains(Flags::ITALIC);
        let hidden = flags.contains(Flags::HIDDEN);

        // Underlines, strikethrough, and Cmd+hover link underline.
        let ul_color = style
            .underline
            .and_then(|c| resolve_color(view, theme, c))
            .unwrap_or(fg);
        if in_link {
            push_deco(
                &mut paint.decorations,
                col,
                width,
                theme.accent,
                UnderlineKind::Single,
            );
        } else if let Some(kind) = underline_kind(flags) {
            push_deco(&mut paint.decorations, col, width, ul_color, kind);
        }
        if flags.contains(Flags::STRIKEOUT) {
            push_deco(
                &mut paint.decorations,
                col,
                width,
                fg,
                UnderlineKind::Strike,
            );
        }

        if !hidden && !grapheme.is_empty() {
            paint.plain_text.push_str(grapheme);
        }
        if hidden || grapheme == " " || grapheme.is_empty() {
            return;
        }

        let mut chars = grapheme.chars();
        let first = chars.next().unwrap();
        let single_char = chars.next().is_none();

        if single_char && width == 1 && is_box_or_block(first) {
            paint.boxes.push(BoxChar {
                col,
                c: first,
                color: fg,
            });
            return;
        }

        let ascii_fast = single_char && width == 1 && first.is_ascii() && !first.is_ascii_control();
        if ascii_fast {
            if let Some(last) = paint.texts.last_mut()
                && !last.centred
                && last.col + last.cells == col
                && last.fg == fg
                && last.bold == bold
                && last.italic == italic
            {
                last.text.push(first);
                last.cells += 1;
                return;
            }
            paint.texts.push(TextRun {
                col,
                cells: 1,
                text: first.to_string(),
                fg,
                bold,
                italic,
                centred: false,
            });
        } else {
            paint.texts.push(TextRun {
                col,
                cells: width,
                text: grapheme.to_owned(),
                fg,
                bold,
                italic,
                centred: true,
            });
        }
    });

    while paint.plain_text.ends_with(' ') {
        paint.plain_text.pop();
    }
    paint
}

fn push_deco(
    out: &mut Vec<Decoration>,
    col: u16,
    cells: u16,
    color: Rgb,
    underline: UnderlineKind,
) {
    if let Some(last) = out.last_mut()
        && last.col + last.cells == col
        && last.color == color
        && last.underline == underline
    {
        last.cells += cells;
    } else {
        out.push(Decoration {
            col,
            cells,
            color,
            underline,
        });
    }
}

fn underline_kind(flags: Flags) -> Option<UnderlineKind> {
    if flags.contains(Flags::UNDERCURL) {
        Some(UnderlineKind::Curl)
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Some(UnderlineKind::Double)
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Some(UnderlineKind::Dotted)
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Some(UnderlineKind::Dashed)
    } else if flags.contains(Flags::UNDERLINE) {
        Some(UnderlineKind::Single)
    } else {
        None
    }
}

struct Pen {
    p: Painter,
    fill: Option<Hsla>,
}

impl Pen {
    fn with(&mut self, f: impl FnOnce(Painter) -> Painter) {
        self.p = f(std::mem::take(&mut self.p));
    }

    fn fill(&mut self, color: Hsla) {
        if self.fill != Some(color) {
            self.fill = Some(color);
            self.with(|p| p.fill_color(color));
        }
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.with(|p| p.fill_rect(px(x), px(y), px(w), px(h)));
    }

    fn font(&mut self, font: &str) {
        thread_local! {
            static FONTS: std::cell::RefCell<Vec<(String, Option<CanvasFont>)>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        let parsed = FONTS.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some((_, f)) = cache.iter().find(|(k, _)| k == font) {
                return f.clone();
            }
            let f = CanvasFont::parse(font);
            if cache.len() >= 24 {
                cache.remove(0);
            }
            cache.push((font.to_owned(), f.clone()));
            f
        });
        if let Some(f) = parsed {
            self.with(|p| p.op(CanvasOp::Font(f)));
        }
    }
}

pub(super) fn draw_row(paint: &RowPaint, m: &Metrics) -> Painter {
    let mut pen = Pen {
        p: Painter::new(),
        fill: None,
    };
    let (cw, lh) = (m.cell_w, m.line_h);
    let mut last_color: Option<(Rgb, Hsla)> = None;
    let mut resolve = |c: Rgb| -> Hsla {
        if let Some((lc, lh_c)) = last_color
            && lc == c
        {
            return lh_c;
        }
        let h = c.to_hsla(1.0);
        last_color = Some((c, h));
        h
    };

    for &(col, cells, c) in &paint.bgs {
        let x0 = (col as f32 * cw).floor();
        let x1 = ((col + cells) as f32 * cw).ceil();
        pen.fill(resolve(c));
        pen.rect(x0, 0.0, x1 - x0, lh);
    }

    pen.with(|p| p.text_baseline(CanvasTextBaseline::Alphabetic));
    let mut current_font = "";
    let mut current_align: Option<CanvasTextAlign> = None;
    let tight_advance = (m.cell_w - m.advance).abs() < 0.01;

    for r in &paint.texts {
        let font = m.font_for(r.bold, r.italic);
        if font != current_font {
            pen.font(font);
            current_font = font;
        }
        pen.fill(resolve(r.fg));
        if r.centred {
            if current_align != Some(CanvasTextAlign::Center) {
                pen.with(|p| p.text_align(CanvasTextAlign::Center));
                current_align = Some(CanvasTextAlign::Center);
            }
            let x = (r.col as f32 + r.cells as f32 * 0.5) * cw;
            pen.with(|p| p.fill_text(&r.text, px(x), px(m.baseline)));
        } else if tight_advance || r.cells == 1 {
            if current_align != Some(CanvasTextAlign::Left) {
                pen.with(|p| p.text_align(CanvasTextAlign::Left));
                current_align = Some(CanvasTextAlign::Left);
            }
            let x = r.col as f32 * cw;
            pen.with(|p| p.fill_text(&r.text, px(x), px(m.baseline)));
        } else {
            // Keep ASCII runs cell-locked when cell_w is device-pixel rounded away from font advance.
            if current_align != Some(CanvasTextAlign::Left) {
                pen.with(|p| p.text_align(CanvasTextAlign::Left));
                current_align = Some(CanvasTextAlign::Left);
            }
            let mut buf = [0u8; 4];
            for (idx, ch) in r.text.chars().enumerate() {
                let x = (r.col as usize + idx) as f32 * cw;
                let s = ch.encode_utf8(&mut buf);
                pen.with(|p| p.fill_text(s, px(x), px(m.baseline)));
            }
        }
    }

    let thin = (m.font_size / 12.0).max(1.0).round();
    for d in &paint.decorations {
        let x = d.col as f32 * cw;
        let w = d.cells as f32 * cw;
        let dc = resolve(d.color);
        pen.fill(dc);
        match d.underline {
            UnderlineKind::Strike => {
                let y = (m.baseline - m.font_size * 0.3).round();
                pen.rect(x, y, w, thin);
            }
            UnderlineKind::Single => {
                let y = (m.baseline + (lh - m.baseline) * 0.45)
                    .round()
                    .min(lh - thin);
                pen.rect(x, y, w, thin);
            }
            UnderlineKind::Double => {
                let y = (m.baseline + (lh - m.baseline) * 0.45)
                    .round()
                    .min(lh - thin * 2.0);
                pen.rect(x, y - thin, w, thin);
                pen.rect(x, y + thin, w, thin);
            }
            UnderlineKind::Dotted => {
                let y = (m.baseline + (lh - m.baseline) * 0.45)
                    .round()
                    .min(lh - thin);
                let mut xx = x;
                while xx < x + w {
                    pen.rect(xx, y, thin, thin);
                    xx += thin * 2.0;
                }
            }
            UnderlineKind::Dashed => {
                let y = (m.baseline + (lh - m.baseline) * 0.45)
                    .round()
                    .min(lh - thin);
                let dash = (cw * 0.5).max(2.0);
                let mut xx = x;
                while xx < x + w {
                    pen.rect(xx, y, dash.min(x + w - xx), thin);
                    xx += dash * 2.0;
                }
            }
            UnderlineKind::Curl => {
                let y = (m.baseline + (lh - m.baseline) * 0.45)
                    .round()
                    .min(lh - thin);
                let amp = thin * 1.15;
                let period = cw.max(4.0);
                pen.with(|p| {
                    let mut path = p.begin_path().move_to(px(x), px(y));
                    let mut xx = x;
                    let mut up = true;
                    while xx < x + w {
                        let next = (xx + period * 0.5).min(x + w);
                        let cy = if up { y - amp * 2.0 } else { y + amp * 2.0 };
                        path = path.quadratic_curve_to(
                            point(px((xx + next) * 0.5), px(cy)),
                            point(px(next), px(y)),
                        );
                        xx = next;
                        up = !up;
                    }
                    path.stroke_color(dc).line_width(px(thin)).stroke()
                });
            }
        }
    }

    for b in &paint.boxes {
        let c = resolve(b.color);
        draw_box(&mut pen, b.c, b.col as f32 * cw, cw, lh, c, thin);
    }

    pen.p
}

fn is_box_or_block(c: char) -> bool {
    arms(c).is_some()
        || matches!(
            c,
            '╭' | '╮'
                | '╯'
                | '╰'
                | '▀'
                | '▁'
                | '▂'
                | '▃'
                | '▄'
                | '▅'
                | '▆'
                | '▇'
                | '█'
                | '▉'
                | '▊'
                | '▋'
                | '▌'
                | '▍'
                | '▎'
                | '▏'
                | '▐'
                | '░'
                | '▒'
                | '▓'
                | '▔'
                | '▕'
        )
}

fn arms(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' => [0, 1, 0, 1],
        '━' => [0, 2, 0, 2],
        '│' => [1, 0, 1, 0],
        '┃' => [2, 0, 2, 0],
        '┌' => [0, 1, 1, 0],
        '┍' => [0, 2, 1, 0],
        '┎' => [0, 1, 2, 0],
        '┏' => [0, 2, 2, 0],
        '┐' => [0, 0, 1, 1],
        '┑' => [0, 0, 1, 2],
        '┒' => [0, 0, 2, 1],
        '┓' => [0, 0, 2, 2],
        '└' => [1, 1, 0, 0],
        '┕' => [1, 2, 0, 0],
        '┖' => [2, 1, 0, 0],
        '┗' => [2, 2, 0, 0],
        '┘' => [1, 0, 0, 1],
        '┙' => [1, 0, 0, 2],
        '┚' => [2, 0, 0, 1],
        '┛' => [2, 0, 0, 2],
        '├' => [1, 1, 1, 0],
        '┝' => [1, 2, 1, 0],
        '┠' => [2, 1, 2, 0],
        '┣' => [2, 2, 2, 0],
        '┤' => [1, 0, 1, 1],
        '┥' => [1, 0, 1, 2],
        '┨' => [2, 0, 2, 1],
        '┫' => [2, 0, 2, 2],
        '┬' => [0, 1, 1, 1],
        '┯' => [0, 2, 1, 2],
        '┰' => [0, 1, 2, 1],
        '┳' => [0, 2, 2, 2],
        '┴' => [1, 1, 0, 1],
        '┷' => [1, 2, 0, 2],
        '┸' => [2, 1, 0, 1],
        '┻' => [2, 2, 0, 2],
        '┼' => [1, 1, 1, 1],
        '┿' => [1, 2, 1, 2],
        '╂' => [2, 1, 2, 1],
        '╋' => [2, 2, 2, 2],
        '═' => [0, 3, 0, 3],
        '║' => [3, 0, 3, 0],
        '╔' => [0, 3, 3, 0],
        '╗' => [0, 0, 3, 3],
        '╚' => [3, 3, 0, 0],
        '╝' => [3, 0, 0, 3],
        '╠' => [3, 3, 3, 0],
        '╣' => [3, 0, 3, 3],
        '╦' => [0, 3, 3, 3],
        '╩' => [3, 3, 0, 3],
        '╬' => [3, 3, 3, 3],
        '╴' => [0, 0, 0, 1],
        '╵' => [1, 0, 0, 0],
        '╶' => [0, 1, 0, 0],
        '╷' => [0, 0, 1, 0],
        '╸' => [0, 0, 0, 2],
        '╹' => [2, 0, 0, 0],
        '╺' => [0, 2, 0, 0],
        '╻' => [0, 0, 2, 0],
        _ => return None,
    })
}

fn draw_box(pen: &mut Pen, c: char, x: f32, cw: f32, lh: f32, color: Hsla, thin: f32) {
    let x0 = x.floor();
    let x1 = (x + cw).ceil();
    let w = x1 - x0;
    let cx = (x0 + w * 0.5).round();
    let cy = (lh * 0.5).round();
    let heavy = (thin * 2.0).max(2.0);
    pen.fill(color);

    if let Some([up, right, down, left]) = arms(c) {
        let mut draw_arm = |weight: u8, dir: u8| {
            if weight == 0 {
                return;
            }
            let t = if weight == 2 { heavy } else { thin };
            let half = (t * 0.5).floor();
            if weight == 3 {
                let off = thin.max(1.0);
                match dir {
                    0 => {
                        pen.rect(cx - off - half, 0.0, thin, cy + off);
                        pen.rect(cx + off - half, 0.0, thin, cy + off);
                    }
                    1 => {
                        pen.rect(cx - off, cy - off - half, x1 - (cx - off), thin);
                        pen.rect(cx - off, cy + off - half, x1 - (cx - off), thin);
                    }
                    2 => {
                        pen.rect(cx - off - half, cy - off, thin, lh - (cy - off));
                        pen.rect(cx + off - half, cy - off, thin, lh - (cy - off));
                    }
                    _ => {
                        pen.rect(x0, cy - off - half, cx + off - x0, thin);
                        pen.rect(x0, cy + off - half, cx + off - x0, thin);
                    }
                }
                return;
            }
            match dir {
                0 => pen.rect(cx - half, 0.0, t, cy + t - half),
                1 => pen.rect(cx - half, cy - half, x1 - (cx - half), t),
                2 => pen.rect(cx - half, cy - half, t, lh - (cy - half)),
                _ => pen.rect(x0, cy - half, cx + t - half - x0, t),
            }
        };
        draw_arm(up, 0);
        draw_arm(right, 1);
        draw_arm(down, 2);
        draw_arm(left, 3);
        return;
    }

    match c {
        '╭' => {
            pen.with(|p| {
                p.begin_path()
                    .move_to(px(cx), px(lh))
                    .quadratic_curve_to(point(px(cx), px(cy)), point(px(x1), px(cy)))
                    .stroke_color(color)
                    .line_width(px(thin))
                    .stroke()
            });
        }
        '╮' => {
            pen.with(|p| {
                p.begin_path()
                    .move_to(px(x0), px(cy))
                    .quadratic_curve_to(point(px(cx), px(cy)), point(px(cx), px(lh)))
                    .stroke_color(color)
                    .line_width(px(thin))
                    .stroke()
            });
        }
        '╯' => {
            pen.with(|p| {
                p.begin_path()
                    .move_to(px(cx), px(0.0))
                    .quadratic_curve_to(point(px(cx), px(cy)), point(px(x0), px(cy)))
                    .stroke_color(color)
                    .line_width(px(thin))
                    .stroke()
            });
        }
        '╰' => {
            pen.with(|p| {
                p.begin_path()
                    .move_to(px(cx), px(0.0))
                    .quadratic_curve_to(point(px(cx), px(cy)), point(px(x1), px(cy)))
                    .stroke_color(color)
                    .line_width(px(thin))
                    .stroke()
            });
        }
        '█' => pen.rect(x0, 0.0, w, lh),
        '▀' => pen.rect(x0, 0.0, w, (lh * 0.5).ceil()),
        '▄' => {
            let h = (lh * 0.5).ceil();
            pen.rect(x0, lh - h, w, h);
        }
        '▁' | '▂' | '▃' | '▅' | '▆' | '▇' => {
            let frac = match c {
                '▁' => 1.0 / 8.0,
                '▂' => 2.0 / 8.0,
                '▃' => 3.0 / 8.0,
                '▅' => 5.0 / 8.0,
                '▆' => 6.0 / 8.0,
                _ => 7.0 / 8.0,
            };
            let h = (lh * frac).round().max(1.0);
            pen.rect(x0, lh - h, w, h);
        }
        '▏' | '▎' | '▍' | '▌' | '▋' | '▊' | '▉' => {
            let frac = match c {
                '▏' => 1.0 / 8.0,
                '▎' => 2.0 / 8.0,
                '▍' => 3.0 / 8.0,
                '▌' => 4.0 / 8.0,
                '▋' => 5.0 / 8.0,
                '▊' => 6.0 / 8.0,
                _ => 7.0 / 8.0,
            };
            pen.rect(x0, 0.0, (w * frac).round().max(1.0), lh);
        }
        '▐' => {
            let bw = (w * 0.5).ceil();
            pen.rect(x1 - bw, 0.0, bw, lh);
        }
        '▔' => pen.rect(x0, 0.0, w, (lh / 8.0).round().max(1.0)),
        '▕' => {
            let bw = (w / 8.0).round().max(1.0);
            pen.rect(x1 - bw, 0.0, bw, lh);
        }
        '░' | '▒' | '▓' => {
            let mut shade = color;
            shade.a *= match c {
                '░' => 0.25,
                '▒' => 0.5,
                _ => 0.75,
            };
            pen.fill(shade);
            pen.rect(x0, 0.0, w, lh);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_plugin_core::terminal::TerminalSize;
    use maka_process::terminal::Screen;

    #[test]
    fn light_theme_keeps_ansi_white_readable_on_light_surface() {
        let mut s = Screen::new(TerminalSize::new(40, 2).unwrap());
        s.write("\x1b[37mwhite\x1b[0m \x1b[30mblack\x1b[0m")
            .unwrap();
        let mut palette = TerminalPalette::default();
        palette.foreground = Some(
            Rgb {
                r: 0x12,
                g: 0x16,
                b: 0x1c,
            }
            .to_hsla(1.0),
        );
        palette.background = Some(
            Rgb {
                r: 0xf3,
                g: 0xf5,
                b: 0xf7,
            }
            .to_hsla(1.0),
        );
        let theme = ThemeColors::from_palette(&palette, None, None);
        assert!(theme.light_mode);
        let hl = RowHighlight {
            selection: None,
            matches: &[],
            current_match: None,
            hovered_link: None,
            find_active: false,
        };
        let row = build_row_paint(View::Live(&s), 0, &theme, &hl);
        assert_eq!(row.plain_text, "white black");
        assert!(row.texts.len() >= 2);
        assert_ne!(row.texts[0].fg, theme.bg);
        assert_ne!(row.texts[0].fg, row.texts[1].fg);
    }

    #[test]
    fn light_theme_preserves_ansi_white_on_dark_and_colored_backgrounds_and_inverse() {
        let mut s = Screen::new(TerminalSize::new(60, 2).unwrap());
        s.write("\x1b[97;40mblackbg\x1b[0m \x1b[97;44mbluebg\x1b[0m \x1b[7;30minv\x1b[0m")
            .unwrap();
        let mut palette = TerminalPalette::default();
        palette.foreground = Some(
            Rgb {
                r: 0x12,
                g: 0x16,
                b: 0x1c,
            }
            .to_hsla(1.0),
        );
        palette.background = Some(
            Rgb {
                r: 0xf3,
                g: 0xf5,
                b: 0xf7,
            }
            .to_hsla(1.0),
        );
        let theme = ThemeColors::from_palette(&palette, None, None);
        assert!(theme.light_mode);
        let hl = RowHighlight {
            selection: None,
            matches: &[],
            current_match: None,
            hovered_link: None,
            find_active: false,
        };
        let row = build_row_paint(View::Live(&s), 0, &theme, &hl);
        let find = |needle: &str| {
            row.texts
                .iter()
                .find(|r| r.text.contains(needle))
                .unwrap_or_else(|| panic!("missing run {needle}: {:?}", row.texts))
        };
        assert!(
            find("blackbg").fg.luma() > 0.7,
            "SGR 97 on black bg must stay bright white, got {:?}",
            find("blackbg").fg
        );
        assert!(
            find("bluebg").fg.luma() > 0.7,
            "SGR 97 on blue bg must stay bright white, got {:?}",
            find("bluebg").fg
        );
        assert!(
            find("inv").fg.luma() > 0.7,
            "inverse text on dark swapped bg must stay bright, got {:?}",
            find("inv").fg
        );
    }

    #[test]
    fn light_theme_inverse_bright_white_on_default_surface_stays_visible() {
        // Matches Terminal.tsx light palette where ansi[15] equals C.surface (theme.bg).
        let mut s = Screen::new(TerminalSize::new(40, 2).unwrap());
        s.write("\x1b[7;97minvwhite\x1b[0m").unwrap();
        let surface_rgb = Rgb {
            r: 0xf3,
            g: 0xf5,
            b: 0xf7,
        };
        let mut palette = TerminalPalette::default();
        palette.foreground = Some(
            Rgb {
                r: 0x12,
                g: 0x16,
                b: 0x1c,
            }
            .to_hsla(1.0),
        );
        palette.background = Some(surface_rgb.to_hsla(1.0));
        let mut theme = ThemeColors::from_palette(&palette, None, None);
        theme.ansi[15] = surface_rgb;
        assert!(theme.light_mode);
        let hl = RowHighlight {
            selection: None,
            matches: &[],
            current_match: None,
            hovered_link: None,
            find_active: false,
        };
        let row = build_row_paint(View::Live(&s), 0, &theme, &hl);
        let run = row
            .texts
            .iter()
            .find(|r| r.text.contains("invwhite"))
            .unwrap();
        assert!(
            run.fg.luma() < 0.25,
            "SGR 7;97 on matching light surface must flip fg to dark readable text, got {:?}",
            run.fg
        );
    }
}
