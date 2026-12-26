use std::{ops::Range, sync::Arc};

use nsh_core::{
    Affinity, AttachmentAlignments, AttributedText, Bounds, EllipsizeMode, FontExtent, Point,
    Points, Size, TextAlign, TextEngine, TextLayout, TextLine, TextOptions, TextPosition,
};
use ratatui_core::style::{Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;

use crate::CellSize;

/// Text measured on a fixed grid, independent of the requested font size.
#[derive(Default)]
#[non_exhaustive]
pub struct CellTextEngine {
    cells: CellSize,
}

/// Whether a row may break between `before` and `after` without a space:
/// either is an ideograph (or kana, hangul, a full-width form), `after` is
/// no closing mark and `before` no opening one.
fn breaks_between(before: &Glyph, after: &Glyph) -> bool {
    let (Some(b), Some(a)) = (before.text.chars().next_back(), after.text.chars().next()) else {
        return false;
    };
    if before.attachment.is_some() || after.attachment.is_some() {
        return false;
    }
    (ideographic(b) || ideographic(a))
        && !closing(a)
        && !opening(b)
        && !a.is_whitespace()
        && !b.is_whitespace()
}

/// A character text breaks around (UAX #14's ID class, roughly).
fn ideographic(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F       // Hangul Jamo
        | 0x2E80..=0x303E     // CJK radicals, punctuation
        | 0x3041..=0x33FF     // kana, CJK compatibility
        | 0x3400..=0x4DBF     // CJK extension A
        | 0x4E00..=0x9FFF     // CJK unified ideographs
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7A3     // Hangul syllables
        | 0xF900..=0xFAFF     // CJK compatibility ideographs
        | 0xFE30..=0xFE4F     // CJK compatibility forms
        | 0xFF00..=0xFFEF     // full-width forms
        | 0x20000..=0x3FFFD)
}

/// A mark that never starts a row (kinsoku's 行頭禁則).
fn closing(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '！'
            | '？'
            | '）'
            | '」'
            | '』'
            | '】'
            | '》'
            | '〉'
            | '〕'
            | '］'
            | '｝'
            | '…'
            | '‥'
            | '・'
            | 'ー'
            | '々'
            | '〜'
            | '％'
            | ','
            | '.'
            | ';'
            | ':'
            | '!'
            | '?'
            | ')'
            | ']'
            | '}'
            | '%'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
    )
}

/// A mark that never ends a row (行末禁則).
fn opening(c: char) -> bool {
    matches!(
        c,
        '（' | '「' | '『' | '【' | '《' | '〈' | '〔' | '［' | '｛' | '(' | '[' | '{'
    )
}

impl CellTextEngine {
    /// Uses the same Cell dimensions as the surface that draws the text.
    pub fn new(cells: CellSize) -> Self {
        Self { cells }
    }
}

#[derive(Clone)]
pub(crate) struct Glyph {
    pub(crate) text: Arc<str>,
    start: u32,
    end: u32,
    pub(crate) width: usize,
    style: Style,
    color: Option<nsh_core::Color>,
    background: Option<nsh_core::Color>,
    /// The underline's own color (`textDecorationColor`), when underlined.
    decoration: Option<nsh_core::Color>,
    hidden: bool,
    attachment: Option<Attachment>,
}

#[derive(Clone, Copy)]
struct Attachment {
    index: usize,
    ascent: usize,
    descent: usize,
}

/// Opaque text prepared once for the core's repeated layout measurements.
#[derive(Default)]
#[non_exhaustive]
pub struct PreparedText {
    text: AttributedText,
    glyphs: Vec<Glyph>,
    /// Cells the first row of each paragraph starts in (`textIndent`,
    /// rounded to whole Cells; never negative).
    indent: usize,
}

pub(crate) struct CellLayout {
    /// The displayed rows: what is drawn, and searched on screen.
    pub(crate) rows: Vec<Row>,
    metrics: Vec<TextLine>,
    row_glyphs: Vec<Range<usize>>,
    attachments: Vec<Option<Point<Points>>>,
    pub(crate) glyphs: Vec<(nsh_core::Bounds<Points>, std::ops::Range<u32>)>,
}

impl CellLayout {
    fn line_glyphs(&self, line_index: usize) -> &[(Bounds<Points>, Range<u32>)] {
        &self.glyphs[self.row_glyphs[line_index].clone()]
    }

    fn caret_x(&self, line_index: usize, line: &TextLine, offset: u32) -> Points {
        self.line_glyphs(line_index)
            .iter()
            .find(|(_, range)| {
                offset < range.end || (range.start == range.end && offset == range.start)
            })
            .map_or(line.x + line.width, |(bounds, _)| bounds.left())
    }
}

pub(crate) struct Row {
    pub(crate) indent: usize,
    /// UTF-16 start offset of this row in the source text, kept even when
    /// the row is empty.
    start: u32,
    pub(crate) glyphs: Vec<Glyph>,
}

impl Glyph {
    /// The characters it draws (UTF-16 offsets of the text).
    pub(crate) fn range(&self) -> std::ops::Range<u32> {
        self.start..self.end
    }

    /// Bold, italic, underline and strike-through, as the run sets them.
    pub(crate) fn modifiers(&self) -> Modifier {
        self.style.add_modifier
    }

    /// The run's color.
    pub(crate) fn color(&self) -> Option<nsh_core::Color> {
        self.color
    }

    /// The color of the run's underline, when it has one of its own.
    pub(crate) fn decoration(&self) -> Option<nsh_core::Color> {
        self.decoration
    }

    /// The run's own background.
    pub(crate) fn background(&self) -> Option<nsh_core::Color> {
        self.background
    }

    /// Whether the glyph only reserves Cells for an inline view, which
    /// draws itself.
    pub(crate) fn is_attachment(&self) -> bool {
        self.attachment.is_some()
    }
}

fn glyphs(text: &AttributedText, cells: CellSize, alignments: &AttachmentAlignments) -> Vec<Glyph> {
    let mut offset = 0;
    text.text
        .graphemes(true)
        .map(|grapheme| {
            let start = offset;
            offset += grapheme.encode_utf16().count() as u32;
            let mut style = Style::default();
            let span = text.span_at(start);
            if let Some(span) = span {
                if span.style.font_weight >= 600 {
                    style = style.add_modifier(Modifier::BOLD);
                }
                if span.style.italic {
                    style = style.add_modifier(Modifier::ITALIC);
                }
                if span.style.decoration.underline {
                    style = style.add_modifier(Modifier::UNDERLINED);
                }
                if span.style.decoration.line_through {
                    style = style.add_modifier(Modifier::CROSSED_OUT);
                }
            }
            let attachment = text
                .attachments
                .iter()
                .enumerate()
                .find(|(_, a)| a.index == start);
            let width = attachment.map_or_else(
                || crate::grapheme_width(grapheme),
                |(_, a)| (a.width / cells.width()).ceil() as usize,
            );
            let attachment = attachment.map(|(index, a)| {
                let font = FontExtent::new(cells.height(), Points::ZERO, cells.height() / 2.0);
                let (ascent, descent) = alignments.extent(a, font);
                // Its rows as a whole, split at the baseline's nearest row
                // line: rounding each side up would give a one-row view
                // centered on the text (`middle`) a row above and below.
                let rows = ((ascent + descent) / cells.height() - 1.0e-4)
                    .ceil()
                    .max(0.0) as usize;
                let above = ((ascent / cells.height() + 0.5).floor().max(0.0) as usize).min(rows);
                Attachment {
                    index,
                    ascent: above,
                    descent: rows - above,
                }
            });
            // A hidden run (`visibility: "hidden"`) keeps its Cells and
            // shows nothing in them: a terminal draws no transparent text.
            // Keep the source grapheme until `layout()` materializes the
            // displayed rows so line breaking matches the visible text.
            let hidden = span.is_some_and(|span| span.style.hidden);
            if hidden {
                style = Style::default();
            }
            // A control character (a tab, an escape, a carriage return)
            // has no shape of its own, and the terminal would act on it
            // instead of drawing it: it keeps its Cells, blank. A line
            // break ends the row and is never drawn.
            let control = grapheme.chars().any(char::is_control) && !grapheme.contains('\n');
            Glyph {
                text: if attachment.is_some() || control {
                    Arc::from(" ".repeat(width))
                } else {
                    Arc::from(grapheme)
                },
                start,
                end: offset,
                width,
                style,
                color: span.map(|span| span.style.color),
                background: span
                    .and_then(|span| span.style.background)
                    .map(|background| background.color),
                decoration: span
                    .filter(|span| span.style.decoration.underline)
                    .and_then(|span| span.style.decoration_color),
                hidden,
                attachment,
            }
        })
        .collect()
}

/// Breaks `glyphs` into rows of at most `columns` Cells, the first row of
/// each paragraph starting `indent` Cells in (its own room narrowed by as
/// much). Each row carries the Cells it starts in: `indent` on a
/// paragraph's first row, 0 on the rest.
fn wrap(glyphs: &[Glyph], columns: usize, indent: usize) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut start = 0;
    let mut first = true;
    while start < glyphs.len() {
        let columns = if first {
            columns.saturating_sub(indent)
        } else {
            columns
        };
        let mut end = start;
        let mut width = 0;
        // The last place the row may break: `(end, next)`, the row ending
        // at `end` and the next starting at `next` (a space between them is
        // dropped).
        let mut space: Option<(usize, usize)> = None;
        let mut has_content = false;
        while end < glyphs.len() && !glyphs[end].text.contains('\n') {
            if width + glyphs[end].width > columns && end > start {
                break;
            }
            // Ideographic text (Chinese, Japanese, Korean) breaks between
            // any two of its characters, as UAX #14 has it, but a closing
            // mark (`，`、`。`、`）`) never starts a row, nor does an
            // opening one (`（`、`「`) end one.
            if has_content && end > start && breaks_between(&glyphs[end - 1], &glyphs[end]) {
                space = Some((end, end));
            }
            width += glyphs[end].width;
            if glyphs[end].attachment.is_none() && glyphs[end].text.as_ref() == " " {
                if has_content {
                    space = Some((end, end + 1));
                }
            } else {
                has_content = true;
            }
            end += 1;
        }
        let mut next = end;
        if end < glyphs.len() && glyphs[end].text.contains('\n') {
            next += 1;
        } else if end < glyphs.len()
            && glyphs[end].attachment.is_none()
            && glyphs[end].text.as_ref() == " "
        {
            while next < glyphs.len()
                && glyphs[next].attachment.is_none()
                && glyphs[next].text.as_ref() == " "
            {
                next += 1;
            }
        } else if end < glyphs.len()
            && end > start
            && breaks_between(&glyphs[end - 1], &glyphs[end])
        {
            // The row is full right at a break between two ideographs.
        } else if end < glyphs.len()
            && let Some((at, after)) = space.filter(|&(s, _)| s > start)
        {
            end = at;
            next = after;
        }
        rows.push(Row {
            indent: if first { indent } else { 0 },
            start: glyphs[start].start,
            glyphs: glyphs[start..end].to_vec(),
        });
        // Only a row that ended at a line break is followed by a paragraph's
        // first row; one cut at a space, or full between ideographs,
        // continues its paragraph.
        first = end < glyphs.len() && glyphs[end].text.contains('\n');
        start = next;
    }
    if glyphs.is_empty() || glyphs.last().is_some_and(|g| g.text.contains('\n')) {
        rows.push(Row {
            indent,
            start: glyphs.last().map_or(0, |g| g.end),
            glyphs: Vec::new(),
        });
    }
    rows
}

impl CellTextEngine {
    fn rows(&self, prepared: &PreparedText, width: Option<Points>) -> Vec<Row> {
        let text = &prepared.text;
        let columns = if text.no_wrap {
            usize::MAX
        } else {
            width.map_or(usize::MAX, |w| {
                ((w / self.cells.width() + 0.01).floor() as usize).max(1)
            })
        };
        let glyphs = &prepared.glyphs;
        // A short label of one word (a name, a time, a field's value) a
        // box too narrow for it squeezes stays one row, cut with `…` where
        // the box ends: `ja` / `so` / `n` down a column reads as three
        // words. A longer run (a URL, a path) still breaks to show it all.
        let columns = if one_short_word(glyphs) {
            usize::MAX
        } else {
            columns
        };
        let mut rows = wrap(glyphs, columns, prepared.indent);
        if text.max_lines > 0 {
            let limit = text.max_lines as usize;
            let truncated = rows.len() > limit;
            rows.truncate(limit);
            if truncated
                && matches!(text.ellipsize, EllipsizeMode::Head | EllipsizeMode::Middle)
                && let Some(row) = rows.last_mut()
            {
                let start = row.start;
                row.glyphs = glyphs
                    .iter()
                    .filter(|glyph| glyph.start >= start && !glyph.text.contains('\n'))
                    .cloned()
                    .collect();
            } else if truncated
                && text.ellipsize == EllipsizeMode::Tail
                && let Some(row) = rows.last_mut()
                && let Some(first) = row.glyphs.first()
            {
                // The last row a clamp shows holds the rest of its
                // paragraph and is cut at the box, as CoreText, Pango and
                // StaticLayout cut it: ending it where it wrapped would
                // leave the ellipsis after a word that fit and the box
                // empty past it.
                let from = glyphs.partition_point(|glyph| glyph.start < first.start);
                row.glyphs = glyphs[from..]
                    .iter()
                    .take_while(|glyph| !glyph.text.contains('\n'))
                    .cloned()
                    .collect();
            }
            let available = width.map_or(usize::MAX, |w| {
                (w / self.cells.width() + 0.01).floor() as usize
            });
            if let Some(row) = rows.last_mut() {
                // An indented first row is cut where its own row ends: the
                // indent takes its Cells from the box's width too.
                let available = available.saturating_sub(row.indent);
                if truncated || row.glyphs.iter().map(|g| g.width).sum::<usize>() > available {
                    ellipsize(&mut row.glyphs, available, text.ellipsize, row.start);
                }
            }
        }
        rows
    }
}

/// The longest word kept on one row when its box is narrower than it.
const SHORT_WORD: usize = 12;

/// Whether `glyphs` are one short word: no space, line break, ideograph
/// or attachment to break at, and at most [`SHORT_WORD`] Cells wide.
fn one_short_word(glyphs: &[Glyph]) -> bool {
    let mut width = 0;
    for (index, glyph) in glyphs.iter().enumerate() {
        if glyph.attachment.is_some()
            || glyph.text.chars().any(char::is_whitespace)
            || (index > 0 && breaks_between(&glyphs[index - 1], glyph))
        {
            return false;
        }
        width += glyph.width;
    }
    width > 0 && width <= SHORT_WORD
}

fn row_extent(row: &[Glyph]) -> (usize, usize) {
    row.iter()
        .filter_map(|g| g.attachment)
        .fold((1, 0), |(ascent, descent), a| {
            (ascent.max(a.ascent), descent.max(a.descent))
        })
}

impl TextEngine for CellTextEngine {
    type Prepared = PreparedText;

    fn prepare(&self, text: &AttributedText) -> Self::Prepared {
        self.prepare_aligned(text, &AttachmentAlignments::default())
    }

    fn prepare_aligned(
        &self,
        text: &AttributedText,
        alignments: &AttachmentAlignments,
    ) -> Self::Prepared {
        PreparedText {
            text: text.clone(),
            glyphs: glyphs(text, self.cells, alignments),
            indent: 0,
        }
    }

    fn prepare_with(
        &self,
        text: &AttributedText,
        alignments: &AttachmentAlignments,
        options: &TextOptions,
    ) -> Self::Prepared {
        let mut prepared = self.prepare_aligned(text, alignments);
        // The grid is whole Cells: any `textIndent` starts the row the
        // nearest Cell in (`TextOptions` has dropped a value that is not
        // positive).
        prepared.indent = options.indent.map_or(0, |indent| {
            let cell = self.cells.width().0;
            if cell > 0.0 {
                (indent.0 / cell).round() as usize
            } else {
                0
            }
        });
        prepared
    }

    fn measure(&self, text: &Self::Prepared, width: Option<Points>) -> Size<Points> {
        let rows = self.rows(text, width);
        let columns = rows
            .iter()
            .map(|r| r.indent + r.glyphs.iter().map(|g| g.width).sum::<usize>())
            .max()
            .unwrap_or(0);
        Size::new(
            self.cells.width() * columns as f32,
            self.cells.height()
                * rows
                    .iter()
                    .map(|row| {
                        let (ascent, descent) = row_extent(&row.glyphs);
                        ascent + descent
                    })
                    .sum::<usize>() as f32,
        )
    }

    /// The bottom of the first row's own Cells: a Cell is its font's
    /// ascent, with nothing below the baseline.
    fn first_baseline(&self, text: &Self::Prepared, width: Points) -> Option<Points> {
        let rows = self.rows(text, Some(width));
        let (ascent, _) = row_extent(&rows.first()?.glyphs);
        Some(self.cells.height() * ascent as f32)
    }

    fn shapes_across_paint_spans(&self) -> bool {
        // Cell widths and line breaking run on the source graphemes; hidden
        // characters are blanked only when materializing displayed rows.
        true
    }

    fn layout(&self, text: &Self::Prepared, size: Size<Points>) -> TextLayout {
        let rows = self.rows(text, Some(size.width));
        let text = &text.text;
        let mut displayed = Vec::new();
        let mut metrics = Vec::new();
        let mut row_glyphs = Vec::new();
        let mut selection_glyphs = Vec::new();
        let mut top = 0;
        let mut attachments = vec![None; text.attachments.len()];
        for mut row in rows {
            let (ascent, descent) = row_extent(&row.glyphs);
            let baseline = top + ascent;
            let glyph_row = baseline - 1;
            let width = row.glyphs.iter().map(|g| g.width).sum::<usize>();
            let start = row.glyphs.first().map_or(row.start, |g| g.start);
            let end = row.glyphs.last().map_or(start, |g| g.end);
            let columns = (size.width / self.cells.width() + 0.01).floor() as usize;
            // An indented first row is shorter by its indent, and aligns
            // within what is left, as CSS aligns a `text-indent` line. The
            // indent is on the row's leading edge: the left in left-to-right
            // text, the right in right-to-left, where the row ends before it.
            let spare = columns.saturating_sub(row.indent + width);
            let align = match text.align {
                TextAlign::Center => spare / 2,
                TextAlign::Right => spare,
                TextAlign::Auto if text.rtl => spare,
                _ => 0,
            };
            let indent = if text.rtl { align } else { row.indent + align };
            metrics.push(TextLine {
                text: String::new(),
                start,
                end,
                x: self.cells.width() * indent as f32,
                y: self.cells.height() * top as f32,
                width: self.cells.width() * width as f32,
                height: self.cells.height() * (ascent + descent) as f32,
                ascender: self.cells.height() * ascent as f32,
                descender: self.cells.height() * descent as f32,
                cap_height: self.cells.height(),
                x_height: self.cells.height(),
            });
            let glyph_start = selection_glyphs.len();
            let mut column = indent;
            for glyph in &row.glyphs {
                if let Some(attachment) = glyph.attachment {
                    attachments[attachment.index] = Some(Point::new(
                        self.cells.width() * column as f32,
                        self.cells.height() * (baseline - attachment.ascent) as f32,
                    ));
                }
                selection_glyphs.push((
                    nsh_core::Bounds::new(
                        nsh_core::Point::new(
                            self.cells.width() * column as f32,
                            self.cells.height() * glyph_row as f32,
                        ),
                        Size::new(self.cells.width() * glyph.width as f32, self.cells.height()),
                    ),
                    glyph.start..glyph.end,
                ));
                column += glyph.width;
            }
            row_glyphs.push(glyph_start..selection_glyphs.len());
            while displayed.len() < glyph_row {
                displayed.push(Row {
                    indent: 0,
                    start,
                    glyphs: Vec::new(),
                });
            }
            for glyph in &mut row.glyphs {
                if glyph.hidden {
                    glyph.text = Arc::from(" ".repeat(glyph.width));
                }
            }
            displayed.push(Row {
                indent,
                start,
                glyphs: row.glyphs,
            });
            top = baseline + descent;
            while displayed.len() < top {
                displayed.push(Row {
                    indent: 0,
                    start: end,
                    glyphs: Vec::new(),
                });
            }
        }
        TextLayout(Arc::new(CellLayout {
            rows: displayed,
            metrics,
            row_glyphs,
            attachments,
            glyphs: selection_glyphs,
        }))
    }

    fn lines(&self, layout: &TextLayout) -> Vec<TextLine> {
        layout
            .downcast::<CellLayout>()
            .map_or_else(Vec::new, |l| l.metrics.clone())
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<Point<Points>>> {
        layout
            .downcast::<CellLayout>()
            .map_or_else(Vec::new, |l| l.attachments.clone())
    }

    fn hit_test(&self, layout: &TextLayout, point: Point<Points>) -> TextPosition {
        let Some(layout) = layout.downcast::<CellLayout>() else {
            return TextPosition::default();
        };
        let Some((index, line)) = layout
            .metrics
            .iter()
            .enumerate()
            .find(|(_, line)| point.y < line.y + line.height)
            .or_else(|| layout.metrics.iter().enumerate().next_back())
        else {
            return TextPosition::default();
        };
        let offset = layout
            .line_glyphs(index)
            .iter()
            .find(|(bounds, _)| point.x <= bounds.center().x)
            .map_or(line.end, |(_, range)| range.start);
        let affinity = if offset == line.end
            && line.start < offset
            && layout
                .metrics
                .get(index + 1)
                .is_some_and(|next| next.start == offset)
        {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        TextPosition::new(offset, affinity)
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        let layout = layout.downcast::<CellLayout>()?;
        let line_index = position.line(&layout.metrics)?;
        let line = layout.metrics.get(line_index)?;
        Some(Bounds::new(
            Point::new(layout.caret_x(line_index, line, position.offset), line.y),
            Size::new(Points::ZERO, line.height),
        ))
    }

    fn range_rects(&self, layout: &TextLayout, range: Range<u32>, out: &mut Vec<Bounds<Points>>) {
        let Some(layout) = layout.downcast::<CellLayout>() else {
            return;
        };
        for (line_index, line) in layout.metrics.iter().enumerate() {
            let start = range.start.max(line.start);
            let end = range.end.min(line.end);
            if start >= end {
                continue;
            }
            let mut left: Option<Points> = None;
            let mut right = Points::ZERO;
            for (bounds, glyph_range) in layout.line_glyphs(line_index) {
                if glyph_range.start < glyph_range.end
                    && glyph_range.start < end
                    && start < glyph_range.end
                {
                    left = Some(left.map_or(bounds.left(), |l| l.min(bounds.left())));
                    right = right.max(bounds.right());
                }
            }
            if let Some(x) = left {
                out.push(Bounds::new(
                    Point::new(x, line.y),
                    Size::new(right - x, line.height),
                ));
            }
        }
    }

    fn register_font(&self, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

fn ellipsize(row: &mut Vec<Glyph>, columns: usize, mode: EllipsizeMode, fallback_offset: u32) {
    let marker = usize::from(mode != EllipsizeMode::Clip && columns > 0);
    let budget = columns.saturating_sub(marker);
    let original = std::mem::take(row);
    let mut left = 0;
    let mut right = original.len();
    let mut used = 0;
    let left_budget = match mode {
        EllipsizeMode::Head => 0,
        EllipsizeMode::Middle => budget.div_ceil(2),
        _ => budget,
    };
    while left < original.len() && used + original[left].width <= left_budget {
        used += original[left].width;
        left += 1;
    }
    if mode == EllipsizeMode::Tail && marker > 0 {
        // Spaces before the ellipsis go, as on the other backends.
        while left > 0
            && original[left - 1].attachment.is_none()
            && original[left - 1].text.as_ref() == " "
        {
            left -= 1;
        }
    }
    if matches!(mode, EllipsizeMode::Head | EllipsizeMode::Middle) {
        while right > left && used + original[right - 1].width <= budget {
            right -= 1;
            used += original[right].width;
        }
    }
    row.extend_from_slice(&original[..left]);
    if marker > 0 {
        let at = original.get(left).or_else(|| original.last());
        let offset = original.get(left).map_or_else(
            || original.last().map_or(fallback_offset, |g| g.end),
            |g| g.start,
        );
        row.push(Glyph {
            text: "…".into(),
            start: offset,
            end: offset,
            width: 1,
            style: at.map_or_else(Style::default, |g| g.style),
            color: at.and_then(|g| g.color),
            background: at.and_then(|g| g.background),
            decoration: at.and_then(|g| g.decoration),
            hidden: at.is_some_and(|g| g.hidden),
            attachment: None,
        });
    }
    row.extend_from_slice(&original[right..]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_drawn_as_blank_cells() {
        let engine = CellTextEngine::default();
        let mut text = AttributedText::default();
        text.push("a\tb\u{1b}[31mc\rd\ne", Default::default());
        let layout = engine.layout(
            &engine.prepare(&text),
            Size::new(Points(320.0), Points(32.0)),
        );
        let layout = layout.downcast::<CellLayout>().unwrap();
        let rows: Vec<String> = layout
            .rows
            .iter()
            .map(|row| row.glyphs.iter().map(|g| &*g.text).collect())
            .collect();
        assert_eq!(rows, ["a b [31mc d", "e"]);
    }

    #[test]
    fn caret_and_selection_use_the_cells_of_a_wide_glyph() {
        let engine = CellTextEngine::default();
        let mut text = AttributedText::default();
        text.push("a啊b", Default::default());
        let layout = engine.layout(
            &engine.prepare(&text),
            Size::new(Points(80.0), Points(16.0)),
        );
        let caret = engine.hit_test(&layout, Point::new(Points(18.0), Points(8.0)));
        assert_eq!(caret, TextPosition::new(2, Affinity::Downstream));
        assert_eq!(
            engine.caret_rect(&layout, caret).unwrap().left(),
            Points(24.0)
        );
        let mut ranges = Vec::new();
        engine.range_rects(&layout, 1..2, &mut ranges);
        assert_eq!(
            ranges,
            [Bounds::new(
                Point::new(Points(8.0), Points::ZERO),
                Size::new(Points(16.0), Points(16.0)),
            )]
        );
    }

    #[test]
    fn partial_combining_cluster_selection_highlights_its_cell() {
        let engine = CellTextEngine::default();
        let mut text = AttributedText::default();
        text.push("e\u{0301}x", Default::default());
        let layout = engine.layout(
            &engine.prepare(&text),
            Size::new(Points(80.0), Points(16.0)),
        );
        let mut ranges = Vec::new();
        engine.range_rects(&layout, 0..1, &mut ranges);
        assert_eq!(
            ranges,
            [Bounds::new(
                Point::new(Points::ZERO, Points::ZERO),
                Size::new(Points(8.0), Points(16.0)),
            )]
        );
    }

    #[test]
    fn middle_ellipsis_edges_round_trip_hit_test_and_selection() {
        let engine = CellTextEngine::default();
        let mut text = AttributedText {
            max_lines: 1,
            ellipsize: EllipsizeMode::Middle,
            ..Default::default()
        };
        text.push("abcdef", Default::default());
        let layout = engine.layout(
            &engine.prepare(&text),
            Size::new(Points(32.0), Points(16.0)),
        );
        // Rendered as "ab…f" across 4 cells of 8pt each: b|… is x=16 (offset 2),
        // …|f is x=24 (offset 5).
        let before_ellipsis = engine.hit_test(&layout, Point::new(Points(16.0), Points(8.0)));
        assert_eq!(before_ellipsis.offset, 2);
        assert_eq!(
            engine.caret_rect(&layout, before_ellipsis).unwrap().left(),
            Points(16.0)
        );
        let after_ellipsis = engine.hit_test(&layout, Point::new(Points(24.0), Points(8.0)));
        assert_eq!(after_ellipsis.offset, 5);
        assert_eq!(
            engine.caret_rect(&layout, after_ellipsis).unwrap().left(),
            Points(24.0)
        );
        // Selecting only "b" (1..2) must cover only b's cell, not the ellipsis.
        let mut ranges = Vec::new();
        engine.range_rects(&layout, 1..2, &mut ranges);
        assert_eq!(
            ranges,
            [Bounds::new(
                Point::new(Points(8.0), Points::ZERO),
                Size::new(Points(8.0), Points(16.0)),
            )]
        );
        // Tail ("abc…"): c|… is x=24 (offset 3), must round-trip to x=24.
        let mut tail_text = AttributedText {
            max_lines: 1,
            ellipsize: EllipsizeMode::Tail,
            ..Default::default()
        };
        tail_text.push("abcdef", Default::default());
        let tail = engine.layout(
            &engine.prepare(&tail_text),
            Size::new(Points(32.0), Points(16.0)),
        );
        let tail_hit = engine.hit_test(&tail, Point::new(Points(24.0), Points(8.0)));
        assert_eq!(tail_hit.offset, 3);
        assert_eq!(
            engine.caret_rect(&tail, tail_hit).unwrap().left(),
            Points(24.0)
        );
        // Head ("…def"): |… is x=0 (offset 0), must round-trip to x=0.
        let mut head_text = AttributedText {
            max_lines: 1,
            ellipsize: EllipsizeMode::Head,
            ..Default::default()
        };
        head_text.push("abcdef", Default::default());
        let head = engine.layout(
            &engine.prepare(&head_text),
            Size::new(Points(32.0), Points(16.0)),
        );
        let head_hit = engine.hit_test(&head, Point::new(Points(0.0), Points(8.0)));
        assert_eq!(head_hit.offset, 0);
        assert_eq!(
            engine.caret_rect(&head, head_hit).unwrap().left(),
            Points(0.0)
        );
    }

    fn laid_out_rows_and_ranges(
        content: &str,
        max_lines: u32,
        ellipsize: EllipsizeMode,
        width: Points,
    ) -> (Vec<String>, Vec<Range<u32>>, TextLayout) {
        let engine = CellTextEngine::default();
        let mut text = AttributedText {
            max_lines,
            ellipsize,
            ..Default::default()
        };
        text.push(content, Default::default());
        let layout = engine.layout(&engine.prepare(&text), Size::new(width, Points(64.0)));
        let rows = layout
            .downcast::<CellLayout>()
            .unwrap()
            .rows
            .iter()
            .map(|row| row.glyphs.iter().map(|g| &*g.text).collect())
            .collect();
        let ranges = engine
            .lines(&layout)
            .into_iter()
            .map(|line| line.start..line.end)
            .collect();
        (rows, ranges, layout)
    }

    #[test]
    fn clamping_an_empty_line_preserves_its_utf16_offset() {
        let engine = CellTextEngine::default();

        // "abc\n\ndef": line 0 is 0..3, empty line 1 is 4..4, line 2 is 5..8.
        let (rows, ranges, tail_layout) =
            laid_out_rows_and_ranges("abc\n\ndef", 2, EllipsizeMode::Tail, Points(80.0));
        assert_eq!(rows, ["abc", "…"]);
        assert_eq!(ranges, [0..3, 4..4]);
        let hit = engine.hit_test(&tail_layout, Point::new(Points(0.0), Points(20.0)));
        assert_eq!(hit.offset, 4);
        assert_eq!(
            engine.caret_rect(&tail_layout, hit).unwrap().origin,
            Point::new(Points(0.0), Points(16.0))
        );
        // Line 0's end caret must stay on line 0 rather than jumping to line 1.
        assert_eq!(
            engine
                .caret_rect(&tail_layout, TextPosition::new(3, Affinity::Downstream))
                .unwrap()
                .origin,
            Point::new(Points(24.0), Points::ZERO)
        );

        let (rows, ranges, _) =
            laid_out_rows_and_ranges("abc\n\ndef", 2, EllipsizeMode::Clip, Points(80.0));
        assert_eq!(rows, ["abc", ""]);
        assert_eq!(ranges, [0..3, 4..4]);

        let (rows, ranges, _) =
            laid_out_rows_and_ranges("abc\n\ndef", 2, EllipsizeMode::Head, Points(80.0));
        assert_eq!(rows, ["abc", "…def"]);
        assert!(!rows[1].contains("abc"));
        assert_eq!(ranges, [0..3, 5..8]);

        let (rows, ranges, _) =
            laid_out_rows_and_ranges("abc\n\ndef", 2, EllipsizeMode::Middle, Points(24.0));
        assert_eq!(rows, ["abc", "d…f"]);
        assert!(!rows[1].contains("abc"));
        assert_eq!(ranges, [0..3, 5..8]);

        // Only newlines follow the clamped empty line: all modes keep 4..4.
        for mode in [
            EllipsizeMode::Tail,
            EllipsizeMode::Head,
            EllipsizeMode::Middle,
        ] {
            let (rows, ranges, _) = laid_out_rows_and_ranges("abc\n\n\n", 2, mode, Points(80.0));
            assert_eq!(rows, ["abc", "…"], "{mode:?}");
            assert_eq!(ranges, [0..3, 4..4], "{mode:?}");
        }
    }

    #[test]
    fn clamping_empty_lines_after_non_bmp_and_leading_newlines() {
        // "😀" is 2 UTF-16 code units: line 0 is 0..2, empty line 1 is 3..3, "end" is 4..7.
        let (rows, ranges, _) =
            laid_out_rows_and_ranges("😀\n\nend", 2, EllipsizeMode::Tail, Points(80.0));
        assert_eq!(rows, ["😀", "…"]);
        assert_eq!(ranges, [0..2, 3..3]);

        let (rows, ranges, _) =
            laid_out_rows_and_ranges("😀\n\nend", 2, EllipsizeMode::Head, Points(80.0));
        assert_eq!(rows, ["😀", "…end"]);
        assert!(!rows[1].contains('😀'));
        assert_eq!(ranges, [0..2, 4..7]);

        let (rows, ranges, _) =
            laid_out_rows_and_ranges("😀\n\nend", 2, EllipsizeMode::Middle, Points(24.0));
        assert_eq!(rows, ["😀", "e…d"]);
        assert!(!rows[1].contains('😀'));
        assert_eq!(ranges, [0..2, 4..7]);

        // Leading empty lines: "\n\ndef" has line 0 at 0..0, line 1 at 1..1, line 2 at 2..5.
        let (rows, ranges, _) =
            laid_out_rows_and_ranges("\n\ndef", 2, EllipsizeMode::Tail, Points(80.0));
        assert_eq!(rows, ["", "…"]);
        assert_eq!(ranges, [0..0, 1..1]);

        let (rows, ranges, _) =
            laid_out_rows_and_ranges("\n\ndef", 2, EllipsizeMode::Head, Points(80.0));
        assert_eq!(rows, ["", "…def"]);
        assert_eq!(ranges, [0..0, 2..5]);

        let (rows, ranges, _) =
            laid_out_rows_and_ranges("\n\ndef", 2, EllipsizeMode::Middle, Points(24.0));
        assert_eq!(rows, ["", "d…f"]);
        assert_eq!(ranges, [0..0, 2..5]);
    }

    #[test]
    fn unclamped_empty_line_offsets_stay_monotonic() {
        let (_, ranges, _) =
            laid_out_rows_and_ranges("\n\n\n", 0, EllipsizeMode::Tail, Points(80.0));
        assert_eq!(ranges, [0..0, 1..1, 2..2, 3..3]);

        let (_, ranges, _) =
            laid_out_rows_and_ranges("你好\n\n世界\n", 0, EllipsizeMode::Tail, Points(80.0));
        assert_eq!(ranges, [0..2, 3..3, 4..6, 7..7]);

        let (_, ranges, _) =
            laid_out_rows_and_ranges("😀\n\nend\n", 0, EllipsizeMode::Tail, Points(80.0));
        assert_eq!(ranges, [0..2, 3..3, 4..7, 8..8]);

        // Trailing spaces consumed at wrap before a newline still advance to the newline's offset.
        let (_, ranges, _) =
            laid_out_rows_and_ranges("abc   \n", 0, EllipsizeMode::Tail, Points(24.0));
        assert_eq!(ranges, [0..3, 6..6, 7..7]);
    }

    #[test]
    fn hidden_newlines_and_words_wrap_identically_to_visible_text() {
        let engine = CellTextEngine::default();
        let split_text = |sample: &str, reveal_chars: usize, max_lines: u32| {
            let mut text = AttributedText {
                max_lines,
                ellipsize: EllipsizeMode::Tail,
                ..Default::default()
            };
            let visible_style = nsh_core::ResolvedTextStyle::default();
            let hidden_style = nsh_core::ResolvedTextStyle {
                hidden: true,
                ..Default::default()
            };
            let split = sample
                .char_indices()
                .nth(reveal_chars)
                .map_or(sample.len(), |(i, _)| i);
            if split > 0 {
                text.push(&sample[..split], visible_style);
            }
            if split < sample.len() {
                text.push(&sample[split..], hidden_style);
            }
            text
        };
        let line_shapes = |layout: &TextLayout| {
            engine
                .lines(layout)
                .into_iter()
                .map(|l| (l.start..l.end, l.x, l.y, l.width, l.height))
                .collect::<Vec<_>>()
        };

        for (sample, max_width, max_lines) in [
            ("Hello\nworld", Points(160.0), 0),
            (
                "Thank you for your order, we will send it today",
                Points(160.0),
                0,
            ),
            ("一二三四，五六", Points(64.0), 0),
            (
                "Thank you for your order, we will send it today",
                Points(160.0),
                1,
            ),
        ] {
            let visible = split_text(sample, sample.chars().count(), max_lines);
            let vp = engine.prepare(&visible);
            let v_measured = engine.measure(&vp, Some(max_width));
            let v_baseline = engine.first_baseline(&vp, max_width);
            let v_layout = engine.layout(&vp, Size::new(max_width, v_measured.height));
            let v_lines = line_shapes(&v_layout);

            for reveal in 0..=sample.chars().count() {
                let text = split_text(sample, reveal, max_lines);
                let prepared = engine.prepare(&text);
                let measured = engine.measure(&prepared, Some(max_width));
                assert_eq!(
                    measured, v_measured,
                    "measure mismatch for {sample:?} at reveal={reveal}"
                );
                assert_eq!(
                    engine.first_baseline(&prepared, max_width),
                    v_baseline,
                    "baseline mismatch for {sample:?} at reveal={reveal}"
                );
                let layout = engine.layout(&prepared, Size::new(max_width, measured.height));
                assert_eq!(
                    line_shapes(&layout),
                    v_lines,
                    "lines mismatch for {sample:?} at reveal={reveal}"
                );
                let cell_layout = layout.downcast::<CellLayout>().unwrap();
                for row in &cell_layout.rows {
                    for glyph in &row.glyphs {
                        if glyph.hidden {
                            assert!(
                                glyph.text.chars().all(|c| c == ' '),
                                "hidden glyph leaked text {:?} in {sample:?} reveal={reveal}",
                                glyph.text
                            );
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::*;

    fn glyphs(s: &str) -> Vec<Glyph> {
        let mut text = AttributedText::default();
        text.push(s, Default::default());
        super::glyphs(&text, CellSize::default(), &Default::default())
    }

    fn rows(text: &str, columns: usize) -> Vec<String> {
        wrap(&glyphs(text), columns, 0)
            .iter()
            .map(|row| row.glyphs.iter().map(|g| g.text.as_ref()).collect())
            .collect()
    }

    /// The rows of `text` with `indent` Cells at each paragraph's start,
    /// each with the Cells it starts in.
    fn indented_rows(text: &str, columns: usize, indent: usize) -> Vec<(usize, String)> {
        wrap(&glyphs(text), columns, indent)
            .iter()
            .map(|row| {
                (
                    row.indent,
                    row.glyphs.iter().map(|g| g.text.as_ref()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn an_indent_narrows_each_paragraphs_first_row() {
        assert_eq!(
            indented_rows("ab cd\nef gh", 4, 1),
            [
                (1, "ab".to_owned()),
                (0, "cd".to_owned()),
                (1, "ef".to_owned()),
                (0, "gh".to_owned()),
            ]
        );
    }

    #[test]
    fn an_empty_paragraph_is_indented_too() {
        assert_eq!(
            indented_rows("a\n\nb", 4, 2),
            [(2, "a".to_owned()), (2, String::new()), (2, "b".to_owned()),]
        );
    }

    #[test]
    fn ideographs_break_between_any_two_characters() {
        assert_eq!(
            rows("看看 NSH TUI 实现到底怎么样", 10),
            ["看看 NSH", "TUI 实现到", "底怎么样"]
        );
    }

    #[test]
    fn closing_marks_never_start_a_row_nor_opening_ones_end_one() {
        assert_eq!(rows("一二三四，五六", 8), ["一二三", "四，五六"]);
        assert_eq!(rows("一二三（四五）", 8), ["一二三", "（四五）"]);
    }

    #[test]
    fn latin_words_still_break_only_at_spaces() {
        assert_eq!(rows("hello world", 8), ["hello", "world"]);
    }

    #[test]
    fn a_short_word_is_one_word_but_a_long_run_or_a_phrase_is_not() {
        assert!(one_short_word(&glyphs("jason")));
        assert!(one_short_word(&glyphs("4:35")));
        assert!(!one_short_word(&glyphs(
            "https://github.com/longbridge/nsh"
        )));
        assert!(!one_short_word(&glyphs("ja son")));
        assert!(!one_short_word(&glyphs("中文")));
        assert!(!one_short_word(&glyphs("")));
    }
}

#[cfg(test)]
mod text_indent_tests {
    use nsh_core::ResolvedTextStyle;

    use super::*;

    /// Two paragraphs of one row each at no width limit.
    fn two_paragraphs() -> AttributedText {
        let mut text = AttributedText::default();
        text.push("one four\nsix", ResolvedTextStyle::default());
        text
    }

    /// The measured size and the lines of `text` laid out in `width`
    /// (`None`: its measured width).
    fn laid_out(
        engine: &CellTextEngine,
        text: &AttributedText,
        width: Option<Points>,
        indent: Option<Points>,
    ) -> (Size<Points>, Vec<TextLine>) {
        let options = TextOptions::default().indent(indent);
        let prepared = engine.prepare_with(text, &Default::default(), &options);
        let size = engine.measure(&prepared, width);
        let box_width = width.unwrap_or(size.width);
        let layout = engine.layout(&prepared, Size::new(box_width, size.height));
        (size, engine.lines(&layout))
    }

    #[test]
    fn text_indent_starts_each_paragraphs_first_line_in() {
        let engine = CellTextEngine::default();
        let text = two_paragraphs();
        // "one four" is eight Cells; the indent adds two.
        let (plain, lines) = laid_out(&engine, &text, None, None);
        assert_eq!(plain.width, Points(64.0));
        assert_eq!(lines[0].x, Points(0.0));
        let (size, lines) = laid_out(&engine, &text, None, Some(Points(16.0)));
        assert_eq!(size.width, Points(80.0));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].x, Points(16.0), "the first paragraph's first line");
        assert_eq!(
            lines[1].x,
            Points(16.0),
            "the second paragraph's first line"
        );
    }

    #[test]
    fn only_each_paragraphs_first_row_is_indented() {
        let engine = CellTextEngine::default();
        let mut text = AttributedText::default();
        text.push("aaaa bbbb cccc", ResolvedTextStyle::default());
        let (_, lines) = laid_out(&engine, &text, Some(Points(64.0)), Some(Points(16.0)));
        let xs: Vec<Points> = lines.iter().map(|line| line.x).collect();
        assert_eq!(xs, [Points(16.0), Points(0.0), Points(0.0)]);
        let starts: Vec<u32> = lines.iter().map(|line| line.start).collect();
        assert_eq!(starts, [0, 5, 10]);
    }

    #[test]
    fn a_centered_first_row_centers_in_what_the_indent_leaves() {
        let engine = CellTextEngine::default();
        let mut text = AttributedText::default();
        text.push("ab", ResolvedTextStyle::default());
        text.align = TextAlign::Center;
        // Eight Cells wide, "ab" two, the indent two: four left to
        // center in, so the row starts four Cells in.
        let (_, lines) = laid_out(&engine, &text, Some(Points(64.0)), Some(Points(16.0)));
        assert_eq!(lines[0].x, Points(32.0));
    }

    #[test]
    fn a_negative_indent_is_no_indent() {
        let engine = CellTextEngine::default();
        let text = two_paragraphs();
        let (_, lines) = laid_out(&engine, &text, None, Some(Points(-16.0)));
        assert_eq!(lines[0].x, Points(0.0));
    }

    #[test]
    fn a_right_to_left_first_row_starts_in_from_the_right_edge() {
        let engine = CellTextEngine::default();
        let mut text = AttributedText::default();
        text.push("abcd", ResolvedTextStyle::default());
        text.rtl = true;
        // Eight Cells wide, four of text, one of indent: the first row ends
        // one Cell before the right edge, so it starts three Cells in.
        let (_, lines) = laid_out(&engine, &text, Some(Points(64.0)), Some(Points(8.0)));
        assert_eq!(lines[0].x, Points(24.0), "{:?}", lines[0]);
        assert_eq!(lines[0].x + lines[0].width, Points(56.0));
    }
}
