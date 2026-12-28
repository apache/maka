//! Pango text engine (engine thread) and text drawing (main thread).
//!
//! Text is typeset once, on the engine thread, with a font map of the
//! engine's own (Pango objects are not thread-safe, and GTK's font map
//! belongs to the main thread). The final layout is plain data: per glyph
//! run the font's description, the glyph ids and positions; the main thread
//! loads the same fonts by description from GTK's font map and draws the
//! glyphs where the engine put them (`gsk::TextNode`), so what was measured
//! is what is drawn. Hinted metrics and rounded glyph positions are off on
//! both sides, so measuring is resolution-independent.
//!
//! Colors and decorations are not part of a layout: they are read from the
//! drawn text's spans, per glyph cluster, so the core keeps a layout for a
//! text that only differs in its colors
//! (`TextEngine::draws_colors_from_text`).

use std::{
    cell::{Cell, OnceCell, RefCell},
    ffi::c_void,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex, OnceLock},
};

use gtk4::{self as gtk, gio, glib, glib::translate::ToGlibPtr, graphene, gsk, prelude::*};
use nsh_core::{
    Affinity, AttributedText, Bounds, Color, DecorationStyle, EllipsizeMode, EventKind, Points,
    ResolvedTextStyle, Size, TextAlign, TextEngine, TextLayout, TextLine, TextPosition, TextSpan,
};
use rustc_hash::FxHashMap;

use crate::view::{NshView, ViewState};

/// Pango units per point.
const SCALE: f32 = pango::SCALE as f32;

/// Pango's glyph of a shaped (attachment) or invisible character.
const GLYPH_EMPTY: u32 = 0x0FFF_FFFF;

/// The bits of `PangoGlyphVisAttr` (`is_cluster_start`, `is_color`); the
/// rest of its word is padding.
const VIS_ATTRS: u32 = 0b11;

/// `PANGO_ANALYSIS_FLAG_IS_ELLIPSIS`: the run is the ellipsis standing in
/// for the text a line cut off.
const ANALYSIS_FLAG_IS_ELLIPSIS: u8 = 1 << 1;

/// `PANGO_ANALYSIS_FLAG_CENTERED_BASELINE`: the run is set on a vertical
/// baseline.
const ANALYSIS_FLAG_CENTERED_BASELINE: u8 = 1 << 0;

/// `PANGO_GLYPH_UNKNOWN_FLAG`: a missing glyph, drawn as a hex box.
const GLYPH_UNKNOWN_FLAG: u32 = 0x1000_0000;

/// iOS's system blue: the selection's tint without `selectionColor`.
const SYSTEM_BLUE: Color = Color(0x007a_ffff);

/// The selection highlight's color: `selectionColor` or the system blue,
/// a translucent color as written and an opaque one at about 30%, as iOS
/// tints selections (`nsh_core::selection::highlight_color`).
fn selection_tint(text: &AttributedText) -> Color {
    nsh_core::selection::highlight_color(
        text.selection_color.unwrap_or(SYSTEM_BLUE),
        nsh_core::geometry::percentage(0.3),
    )
}

/// Cap height and x height (in ems) of fonts whose tables do not say.
const CAP_HEIGHT: f32 = 0.7;
const X_HEIGHT: f32 = 0.5;

/// Font files registered by any engine; the main thread adds them to its
/// font map before loading fonts to draw with.
static FONT_FILES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn to_pango(points: f32) -> i32 {
    (points * SCALE).round() as i32
}

fn from_pango(units: i32) -> f32 {
    units as f32 / SCALE
}

#[link(name = "harfbuzz")]
unsafe extern "C" {
    fn hb_ot_metrics_get_position(font: *mut c_void, tag: u32, position: *mut i32) -> i32;
    fn hb_font_get_scale(font: *mut c_void, x: *mut i32, y: *mut i32);
}

/// The cap height and x height (points) of `font` at `size` points, from
/// its OS/2 table (HarfBuzz's metrics; Pango's have neither); typical
/// proportions when the table has none.
fn cap_and_x_height(font: &pango::Font, size: f32) -> (f32, f32) {
    const CAP: u32 = u32::from_be_bytes(*b"cpht");
    const X: u32 = u32::from_be_bytes(*b"xhgt");
    // SAFETY: `font` is a live `PangoFont`; the HarfBuzz font it returns
    // is owned by it (not referenced here) and outlives this call.
    let hb = unsafe { pango::ffi::pango_font_get_hb_font(font.to_glib_none().0) } as *mut c_void;
    let fallback = (size * CAP_HEIGHT, size * X_HEIGHT);
    if hb.is_null() {
        return fallback;
    }
    let (mut sx, mut sy) = (0, 0);
    // SAFETY: `hb` is a valid `hb_font_t`; both out pointers are locals.
    unsafe { hb_font_get_scale(hb, &mut sx, &mut sy) };
    if sy == 0 {
        return fallback;
    }
    let get = |tag: u32, default: f32| {
        let mut position = 0;
        // SAFETY: as above.
        let found = unsafe { hb_ot_metrics_get_position(hb, tag, &mut position) } != 0;
        if found && position > 0 {
            position as f32 / sy as f32 * size
        } else {
            default
        }
    };
    (get(CAP, fallback.0), get(X, fallback.1))
}

/// The family of the desktop's UI font (`gtk-font-name`), read on the main
/// thread for the engine's default family.
pub(crate) fn ui_family() -> Arc<str> {
    gtk::Settings::default()
        .and_then(|s| s.gtk_font_name())
        .and_then(|name| pango::FontDescription::from_string(&name).family())
        .filter(|f| !f.is_empty())
        .map_or_else(|| "sans-serif".into(), |f| f.as_str().into())
}

/// The font of `style` as text views lay it out: `ui_family` stands for
/// `fontFamily` unset, the size is absolute (1 point is 1 GTK pixel).
/// Letter spacing (`AttrInt::new_letter_spacing`), line height
/// (`AttrInt::new_line_height_absolute`) and `fontVariant` are attributes,
/// not part of the font.
pub(crate) fn font_description(
    style: &ResolvedTextStyle,
    ui_family: &str,
) -> pango::FontDescription {
    let mut desc = pango::FontDescription::new();
    match style.font_family {
        Some(family) => desc.set_family(&resolve_family(&family.name(), ui_family)),
        None => desc.set_family(ui_family),
    }
    desc.set_weight(weight(style.font_weight));
    // Always set: a run's font attribute leaves unset fields to the
    // layout's base font, which is the first run's (an italic comment
    // first would make the whole text italic).
    desc.set_style(if style.italic {
        pango::Style::Italic
    } else {
        pango::Style::Normal
    });
    desc.set_absolute_size(f64::from(style.font_size.0) * f64::from(pango::SCALE));
    if style.font_variation_settings != Default::default() {
        // Over the weight's own `wght`, as in CSS.
        use std::fmt::Write;
        let mut axes = String::new();
        for (tag, value) in style.font_variation_settings.axes() {
            if !axes.is_empty() {
                axes.push(',');
            }
            let _ = write!(axes, "{}={value}", tag.escape_ascii());
        }
        desc.set_variations(Some(&axes));
    }
    desc
}

thread_local! {
    static UI_FAMILY: OnceCell<Arc<str>> = const { OnceCell::new() };
}

/// [`font_description`] on the main thread, with the desktop's UI family.
pub(crate) fn main_font_description(style: &ResolvedTextStyle) -> pango::FontDescription {
    UI_FAMILY.with(|family| font_description(style, family.get_or_init(ui_family)))
}

/// The Pango family list of a `fontFamily` value: CSS generic and system
/// names map to fontconfig's, a comma-separated stack stays one (Pango
/// takes family lists).
fn resolve_family(name: &str, ui: &str) -> String {
    let mut out = String::with_capacity(name.len());
    use nsh_core::FamilyName;
    nsh_core::for_each_font_family(name, |family| {
        let family = match family {
            FamilyName::Monospace => "monospace",
            FamilyName::Serif => "serif",
            // Pango's list is comma-separated: a quoted name with a comma
            // in it can't be one of its families.
            FamilyName::Named(f) if f.contains(',') => return,
            FamilyName::Named(f) => f,
            _ => ui,
        };
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(family);
    });
    if out.is_empty() {
        out.push_str(ui);
    }
    out
}

/// Pango's weight nearest to a CSS weight.
fn weight(w: u16) -> pango::Weight {
    match (w + 50) / 100 {
        0 | 1 => pango::Weight::Thin,
        2 => pango::Weight::Ultralight,
        3 => pango::Weight::Light,
        4 => pango::Weight::Normal,
        5 => pango::Weight::Medium,
        6 => pango::Weight::Semibold,
        7 => pango::Weight::Bold,
        8 => pango::Weight::Ultrabold,
        _ => pango::Weight::Heavy,
    }
}

/// The UTF-16 offset of every byte offset of `text` that starts a
/// character (and of its end); other entries are those of the character
/// they are in.
fn utf16_offsets(text: &str) -> Box<[u32]> {
    let mut out = vec![0u32; text.len() + 1];
    let mut units = 0u32;
    for (i, c) in text.char_indices() {
        out[i..i + c.len_utf8()].fill(units);
        units += c.len_utf16() as u32;
    }
    out[text.len()] = units;
    out.into()
}

/// The byte offset of the UTF-16 offset `units` in `text`, walking on from
/// `(byte, unit)` (a character boundary at or before it); offsets inside a
/// surrogate pair round up, offsets past the end clamp.
fn utf16_to_byte(text: &str, from: (usize, u32), units: u32) -> usize {
    let (mut byte, mut at) = from;
    for c in text[byte..].chars() {
        if at >= units {
            break;
        }
        at += c.len_utf16() as u32;
        byte += c.len_utf8();
    }
    byte
}

/// An end ellipsis follows no whitespace. Pango ends an ellipsized line where
/// its measurement lands, after a space too ("for the catalogue ..."); the
/// whitespace before the ellipsis is dropped from the line's `runs` (from
/// index `first`): it is not drawn and takes no room, the ellipsis comes up
/// to the word, and the line moves on by `flush` of the room freed, as its
/// alignment places it (0 left, 0.5 centre, 1 right). Returns that room in
/// points.
fn drop_space_before_ellipsis(runs: &mut Vec<Run>, first: usize, text: &str, flush: f32) -> f32 {
    let cut = runs[first..]
        .iter()
        .filter(|r| r.ellipsis)
        .flat_map(|r| r.glyphs.iter().map(|g| g.index))
        .min();
    let Some(cut) = cut else {
        return 0.0;
    };
    let is_space = |index: u32| {
        text[utf16_to_byte(text, (0, 0), index)..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
    };
    let mut before: Vec<u32> = runs[first..]
        .iter()
        .filter(|r| !r.ellipsis)
        .flat_map(|r| r.glyphs.iter().map(|g| g.index))
        .filter(|&i| i < cut)
        .collect();
    before.sort_unstable();
    before.dedup();
    let mut from = cut;
    for &index in before.iter().rev() {
        if !is_space(index) {
            break;
        }
        from = index;
    }
    if from == cut {
        return 0.0;
    }
    // Later runs, in visual order, move up by what the earlier ones lost.
    let mut shift = 0;
    let mut k = first;
    while k < runs.len() {
        let run = &mut runs[k];
        run.x -= from_pango(shift);
        if !run.ellipsis {
            run.glyphs.retain(|g| {
                let gone = g.index >= from && g.index < cut;
                if gone {
                    shift += g.width;
                }
                !gone
            });
        }
        run.end -= from_pango(shift);
        if run.glyphs.is_empty() {
            runs.remove(k);
        } else {
            k += 1;
        }
    }
    let freed = from_pango(shift);
    for run in &mut runs[first..] {
        run.x += freed * flush;
        run.end += freed * flush;
    }
    freed
}

/// The length in bytes of the paragraph separator `text` starts with.
fn separator_len(text: &str) -> usize {
    if text.starts_with("\r\n") {
        2
    } else if text.starts_with(['\n', '\r']) {
        1
    } else if text.starts_with('\u{2029}') {
        3
    } else {
        0
    }
}

/// The index of the span containing the UTF-16 offset `index` (the last
/// one past the end).
fn span_at(spans: &[TextSpan], index: u32) -> usize {
    spans
        .partition_point(|s| s.end <= index)
        .min(spans.len().saturating_sub(1))
}

/// Metrics of a font a run is set in.
#[derive(Debug)]
struct FontInfo {
    /// `Font::describe_with_absolute_size`, then a newline and the font's
    /// file when Fontconfig knows it: the main thread loads that same file
    /// (#3583).
    desc: Arc<str>,
    /// Em size (points).
    size: f32,
    /// Top of the underline above the baseline, and its thickness.
    underline: (f32, f32),
    /// Top of the strikethrough above the baseline, and its thickness.
    strikethrough: (f32, f32),
    /// Cap height and x height (points), for `onTextLayout`.
    cap_x: (f32, f32),
    /// Ascent and descent (points), for span backgrounds.
    extents: (f32, f32),
}

/// One glyph of a run (Pango units, as Pango shaped it).
#[derive(Debug, Clone, Copy)]
struct Glyph {
    id: u32,
    /// Advance.
    width: i32,
    x_offset: i32,
    y_offset: i32,
    /// `PangoGlyphVisAttr` bits (cluster start, color glyph).
    attr: u32,
    /// UTF-16 offset of the glyph's cluster.
    index: u32,
}

/// A glyph run in one font, at its pen position in the content box.
#[derive(Debug)]
struct Run {
    font: Arc<FontInfo>,
    /// Pen x of the first glyph (points).
    x: f32,
    /// Pen x after the last glyph.
    end: f32,
    /// Baseline (points).
    baseline: f32,
    /// Set right to left: its glyphs go in decreasing text order.
    rtl: bool,
    /// The run is the ellipsis of a cut off line: it stands for text that
    /// is not shown, so it is never selected.
    ellipsis: bool,
    glyphs: Vec<Glyph>,
}

/// One line of a final layout.
#[derive(Debug)]
struct Line {
    info: TextLine,
    /// Its runs in [`LinuxLayout::runs`].
    runs: std::ops::Range<usize>,
    /// Its baseline: where its runs are drawn (`info.ascender` is from its
    /// logical top, which a `lineHeight` moves off the line's top).
    baseline: f32,
    /// See [`LinuxLayout::edges`]; empty until the first caret or hit test
    /// on the line.
    edges: OnceLock<Box<[(f32, u32)]>>,
}

/// A final layout: plain data, drawn on the main thread.
#[derive(Debug, Default)]
pub(crate) struct LinuxLayout {
    runs: Vec<Run>,
    lines: Vec<Line>,
    attachments: Vec<Option<(f32, f32)>>,
    /// Per attachment, in order: its UTF-16 index in the text and its
    /// width (points), for hit testing (the glyph runs hold no glyph for
    /// it).
    attachment_extents: Vec<(u32, f32)>,
}

/// A stretch of one line the caret moves over as a unit (content
/// coordinates): the glyphs of one cluster, or an attachment.
#[derive(Debug, Clone, Copy)]
struct Cluster {
    /// Left and right edge.
    x0: f32,
    x1: f32,
    /// The UTF-16 offsets it starts and ends at (logical order).
    start: u32,
    end: u32,
    /// Its glyphs run right to left: the start is at the right edge.
    rtl: bool,
    /// It is the ellipsis of a cut off line.
    ellipsis: bool,
}

impl Cluster {
    /// The text offset of the caret at its left edge.
    fn left_offset(&self) -> u32 {
        if self.rtl { self.end } else { self.start }
    }

    /// The text offset of the caret at its right edge.
    fn right_offset(&self) -> u32 {
        if self.rtl { self.start } else { self.end }
    }
}

/// What [`PangoTextEngine::prepare`] makes.
pub(crate) struct Prepared {
    layout: pango::Layout,
    /// UTF-16 offset of each byte offset of the text.
    utf16: Box<[u32]>,
    /// How far the root strut's baseline is below its line's top with a
    /// fixed `lineHeight` (`None`: no fixed line height), and the root
    /// font's size.
    strut: Option<(f32, f32)>,
    /// Byte offsets of the attachments' placeholders, in order, with how
    /// far the attachment's top is above the baseline
    /// (`TextAttachment::ascent`).
    attachments: Vec<(u32, f32)>,
    /// Per attachment, in order: its UTF-16 index and width (points).
    attachment_extents: Vec<(u32, f32)>,
    max_lines: u32,
    ellipsize: pango::EllipsizeMode,
    no_wrap: bool,
    /// The text, when it has more than one paragraph and is ellipsized
    /// after a number of lines.
    paragraphs: Option<Box<str>>,
    /// The attributes of the whole text, while the layout's text is cut
    /// after the last line that shows (see [`PangoTextEngine::configure`]).
    joined: RefCell<Option<pango::AttrList>>,
    /// Font size of the spans, by the byte offset each ends at.
    sizes: Vec<(u32, f32)>,
    /// How far each span's baseline is above its line's (points,
    /// `ResolvedTextStyle::baseline_shift`), by the byte offset it ends at;
    /// empty when none is shifted.
    shifts: Vec<(u32, f32)>,
    /// Extra width lines may take when breaking (Pango units): letter
    /// spacing ends a line measured without a width, but counts when a
    /// width is set.
    slack: i32,
    /// Where lines go in extra width when Pango does not align them (no
    /// width set): 0 left, 0.5 center, 1 right.
    flush: f32,
    /// Text with runs in fallback fonts: their rises depend on which run
    /// starts each line ([`natural_line_heights`]), so they are measured
    /// again for each width.
    natural: Option<NaturalHeights>,
    /// The layout width and text length the rises were measured for.
    natural_for: Cell<(i32, i32)>,
    /// The layout widths (Pango units, from inclusive, until exclusive)
    /// the layout's lines break the same at, when they are wrapped at
    /// its current width, start at its left edge and run left to right:
    /// every line still fits and no line's first word fits on the line
    /// before, so a new width in the range keeps the layout rather than
    /// breaking (and shaping) it again.
    same_breaks: Cell<Option<(i32, i32)>>,
    /// The paragraph shaped once on a single line, when its lines can be
    /// broken from those glyphs at any width ([`Reflow`]); `None` before
    /// the first width change, `Some(None)` when it cannot.
    reflow: std::cell::OnceCell<Option<Reflow>>,
    /// The lines [`Self::reflow`] broke at the width the text was last
    /// configured for, when they stand for the layout's.
    reflowed: RefCell<Option<Reflowed>>,
    /// Where the layout goes when this text is dropped, for the next text
    /// prepared in the same direction to reuse.
    pool: Rc<LayoutPool>,
}

/// No run of whitespace: Pango hangs (does not count) only one space a
/// line breaks after, so longer runs break as it measures them.
fn single_spaces(text: &str) -> bool {
    !text
        .chars()
        .zip(text.chars().skip(1))
        .any(|(a, b)| a.is_whitespace() && b.is_whitespace())
}

/// A paragraph of left-to-right text, without attachments, tabs, soft
/// hyphens or indent, shaped once without a width: wrapping it at another
/// width only chooses where its lines break, as its glyphs and their
/// advances do not change, so it skips Pango's itemizing and shaping of the
/// whole text for each width. Its runs may be in several fonts and sizes:
/// each run's box around the baseline does not depend on the line it lands
/// on either, so a line's box is the union of its runs' boxes.
struct Reflow {
    /// The runs in text order.
    runs: Vec<ReflowRun>,
    /// The glyphs in text order, with the byte offset of their cluster.
    glyphs: Vec<(Glyph, u32)>,
    /// Break opportunities after the first character: byte offset, index
    /// of the first glyph after it, pen x there, and the pen x after the
    /// last glyph before it that is not whitespace, and the advance of
    /// the space it ends a line with (Pango sets it to zero there).
    breaks: Vec<(u32, u32, i32, i32, i32)>,
    /// Pen x after all glyphs and after the last that is not whitespace.
    end: (i32, i32),
    text_len: u32,
}

/// One run of a [`Reflow`]: an item Pango shaped in one font.
struct ReflowRun {
    font: Arc<FontInfo>,
    /// The end of its glyphs in [`Reflow::glyphs`] (they start where the
    /// run before ends).
    end: u32,
    /// How far its line box reaches above and below the baseline (Pango
    /// units): its font's logical box, moved by its rise and grown by its
    /// line height, as Pango boxes each run of a line.
    above: i32,
    below: i32,
    /// How far its baseline is above the line's (points).
    shift: f32,
}

/// A line broken from a [`Reflow`].
#[derive(Clone, Copy, Debug)]
struct ReflowLine {
    /// Its glyphs in [`Reflow::glyphs`], and its byte range.
    glyphs: (u32, u32),
    bytes: (u32, u32),
    /// Its width (Pango units), without the space it breaks after.
    width: i32,
    /// How far it reaches above and below its baseline: its height is
    /// the sum.
    above: i32,
    below: i32,
}

/// The lines broken from a [`Reflow`] at a width.
struct Reflowed {
    width: i32,
    lines: Vec<ReflowLine>,
}

impl Reflow {
    /// Breaks the lines at `width` (Pango units) into `lines`, each at the
    /// last opportunity its text before trailing whitespace fits (as Pango
    /// does); `false` when a word does not fit a line of its own, which
    /// Pango breaks between characters.
    fn lines(&self, width: i32, lines: &mut Vec<ReflowLine>) -> bool {
        lines.clear();
        let line = |glyphs, bytes, width| ReflowLine {
            glyphs,
            bytes,
            width,
            above: 0,
            below: 0,
        };
        let (mut glyph, mut byte, mut x) = (0u32, 0u32, 0i32);
        let mut last: Option<(u32, u32, i32, i32)> = None;
        let mut i = 0;
        loop {
            let (b, g, at, content, trail) = match self.breaks.get(i) {
                Some(&brk) => brk,
                None => (
                    self.text_len,
                    self.glyphs.len() as u32,
                    self.end.0,
                    self.end.0,
                    0,
                ),
            };
            if b <= byte {
                i += 1;
                continue;
            }
            if content - trail - x <= width {
                if i == self.breaks.len() {
                    lines.push(line((glyph, g), (byte, b), at - x));
                    break;
                }
                last = Some((b, g, at, trail));
                i += 1;
                continue;
            }
            let Some((lb, lg, lx, trail)) = last.take() else {
                return false;
            };
            lines.push(line((glyph, lg), (byte, lb), lx - x - trail));
            (glyph, byte, x) = (lg, lb, lx);
        }
        // Each line's box: the union of its runs' boxes and the baseline
        // (Pango starts a line's logical rectangle empty at the baseline).
        let mut first = 0;
        for line in lines.iter_mut() {
            let (g0, g1) = line.glyphs;
            if g1 <= g0 {
                return false;
            }
            while self.runs[first].end <= g0 {
                first += 1;
            }
            let mut k = first;
            loop {
                let run = &self.runs[k];
                line.above = line.above.max(run.above);
                line.below = line.below.max(run.below);
                if run.end >= g1 {
                    break;
                }
                k += 1;
            }
        }
        true
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let mut pool = self.pool.borrow_mut();
        if pool.len() < LAYOUT_POOL_SIZE {
            pool.push(self.layout.clone());
        }
    }
}

/// Layouts of dropped texts: a text whose content changes is prepared
/// again, and taking a layout from here skips making a new `PangoLayout`
/// and finalizing the old one.
type LayoutPool = RefCell<Vec<pango::Layout>>;

/// At most this many spare layouts per direction.
const LAYOUT_POOL_SIZE: usize = 256;

impl Prepared {
    /// How far the baseline of the text at the byte offset `byte` is above
    /// its line's (points).
    fn shift_at(&self, byte: i32) -> f32 {
        self.shifts
            .get(self.shifts.partition_point(|&(end, _)| end as i32 <= byte))
            .or(self.shifts.last())
            .map_or(0.0, |&(_, shift)| shift)
    }
}

/// What the line of a run whose baseline is shifted by `shift` holds for it
/// above and below its baseline (Pango units). In lines as tall as their
/// fonts, the run's line box moved with it; with a fixed `lineHeight`
/// (`strut`: the paragraph's box), that line height, grown only where the
/// run's font reaches past it, as for an attachment.
fn shifted_box(metrics: FontMetrics, shift: i32, fixed: bool, strut: (i32, i32)) -> (i32, i32) {
    let (up, down) = if fixed {
        (metrics.ascent, metrics.descent)
    } else {
        metrics.line_box()
    };
    ((up + shift).max(strut.0), (down - shift).max(strut.1))
}

/// What [`natural_line_heights`] measures the line heights from: the
/// attributes without them, and its inputs.
struct NaturalHeights {
    attrs: pango::AttrList,
    natural: Vec<(u32, u32, i32, i32)>,
    placeholders: Vec<(u32, u32)>,
    root_height: i32,
    fixed: Vec<(u32, u32)>,
    strut_box: Option<(i32, i32)>,
    shifted: bool,
}

/// A font's vertical metrics (Pango units).
#[derive(Clone, Copy)]
struct FontMetrics {
    ascent: i32,
    descent: i32,
    /// The space the font asks for between lines (`hhea`'s or `OS/2`'s line
    /// gap): Pango's own lines leave it out.
    gap: i32,
}

impl FontMetrics {
    /// The box of a line without a `lineHeight`, above and below its
    /// baseline: the font's ascent and descent, with its line gap spread
    /// evenly around them, as a browser lays out `line-height: normal`.
    fn line_box(self) -> (i32, i32) {
        // Half as Pango halves a run's leading, so a run in the font itself
        // needs no rise.
        let above = self.gap / 2;
        (self.ascent + above, self.descent + self.gap - above)
    }
}

/// The text engine of one engine thread.
pub(crate) struct PangoTextEngine {
    font_map: pango::FontMap,
    /// Contexts with a left-to-right and a right-to-left base direction.
    ltr: pango::Context,
    rtl: pango::Context,
    /// The family of `fontFamily` unset (the desktop's UI font).
    ui_family: Arc<str>,
    fonts: RefCell<FxHashMap<(pango::Font, u32), Arc<FontInfo>>>,
    /// The metrics of each font description's primary face.
    line_heights: RefCell<FxHashMap<pango::FontDescription, FontMetrics>>,
    /// Spare layouts made with `ltr` and with `rtl`.
    ltr_pool: Rc<LayoutPool>,
    rtl_pool: Rc<LayoutPool>,
}

/// The spans on the root's line height (byte ranges) and the strut's box
/// (above and below the baseline, Pango units), and whether some span's
/// baseline is shifted.
type StrutRuns<'a> = (&'a [(u32, u32)], Option<(i32, i32)>, bool);

/// From this many line heights and rises on, [`natural_line_heights`] makes
/// the attribute list anew instead of inserting them: about where the two
/// take as long.
const REBUILT_ATTRS: usize = 256;

/// The first of `ranges` that ends after the byte `at`. The ranges are a
/// paragraph's spans or its attachments' placeholders: in order, and none
/// overlaps another. Searched, not walked: a paragraph of highlighted code
/// has thousands, and asks for each of its runs.
fn first_after<T>(ranges: &[T], end: impl Fn(&T) -> u32, at: u32) -> usize {
    ranges.partition_point(|r| end(r) <= at)
}

/// Sets the line height of spans without one to their font's natural
/// height (`natural`: byte range and [`FontMetrics::line_box`] of the spans'
/// own fonts), around the attachments' placeholders, which keep their own.
///
/// Runs in fallback fonts (CJK, emoji) take exactly the primary font's box
/// too: Pango spreads an absolute line height evenly above and below a run,
/// so a face with other proportions would stick out of the primary font's
/// ascent or descent, or (shrunk to fit) leave a line of fallback text
/// alone shorter than its primary font with its baseline elsewhere. Those
/// runs get the primary font's line height and a rise that moves their box
/// onto its ascent and descent; glyphs are drawn on the line's baseline,
/// so the rise moves only the box. Finding them takes a layout pass,
/// skipped for ASCII text (no fallback).
///
/// Spans with a baseline shift are in `natural` with the box their line has
/// to hold for them ([`shifted_box`]) and have their shift as a rise, which
/// keeps their runs apart from the text around them; the rise their box
/// needs takes its place.
///
/// `natural`, `placeholders` and `fixed` are each in order without overlaps
/// ([`first_after`]). The layout's runs are not: they come in visual order,
/// which goes backwards through right-to-left text.
fn natural_line_heights(
    layout: &pango::Layout,
    attrs: &pango::AttrList,
    s: &str,
    natural: &[(u32, u32, i32, i32)],
    placeholders: &[(u32, u32)],
    root_height: i32,
    (fixed, strut_box, shifted): StrutRuns,
) {
    if natural.is_empty() && (fixed.is_empty() || strut_box.is_none()) {
        return;
    }
    // Byte range, line height and rise of each run whose box is not the
    // primary font's.
    let mut fallbacks: Vec<(u32, u32, i32, i32)> = Vec::new();
    // Spans in more than one font may sit off the strut even in ASCII.
    if !s.is_ascii() || shifted || (strut_box.is_some() && fixed.len() > 1) {
        let mut iter = layout.iter();
        loop {
            if let Some(run) = iter.run_readonly() {
                let item = run.item();
                let start = item.offset() as u32;
                let end = start + item.length() as u32;
                let on_placeholder = placeholders
                    .get(first_after(placeholders, |r| r.1, start))
                    .is_some_and(|&(a, _)| a < end);
                let span = natural
                    .get(first_after(natural, |r| r.1, start))
                    .filter(|&&(a, b, _, _)| start >= a && end <= b);
                // A run of a span on the root's line height: Pango spreads
                // that height around the run's own font (a smaller span,
                // a CJK fallback), so its box sits off the strut's and the
                // line grows past the paragraph's line height. A rise
                // moves the box onto the strut's (glyphs stay on the
                // baseline), as the other platforms keep such a line
                // exactly the strut's height.
                let strut_run = strut_box
                    .filter(|_| !on_placeholder && span.is_none())
                    .filter(|_| {
                        fixed
                            .get(first_after(fixed, |r| r.1, start))
                            .is_some_and(|&(a, b)| start >= a && end <= b)
                    });
                if let Some((up, down)) = strut_run {
                    let (_, logical) = iter.run_extents();
                    let baseline = iter.baseline();
                    let above = baseline - logical.y();
                    let below = logical.y() + logical.height() - baseline;
                    // Pango spreads the leading evenly around the run's
                    // own box (not in the run's extents).
                    let rise = up - above - (up + down - above - below) / 2;
                    if rise != 0 {
                        fallbacks.push((start, end, 0, rise));
                    }
                } else if let (false, Some(&(_, _, ascent, descent))) = (on_placeholder, span) {
                    // The run's box as Pango places it (its glyphs' box,
                    // moved by the baseline Pango aligns the line's runs
                    // to), around the line's baseline.
                    let (_, logical) = iter.run_extents();
                    let baseline = iter.baseline();
                    let above = baseline - logical.y();
                    let below = logical.y() + logical.height() - baseline;
                    // Pango moves the box up by half the leading; the rise
                    // moves it onto the primary font's line box, moved the
                    // same way. A run in the primary font needs none, and
                    // takes its span's line height below.
                    let height = (ascent + descent).max(root_height);
                    let target = ascent + (height - ascent - descent) / 2;
                    let rise = target - above - (height - above - below) / 2;
                    if rise != 0 {
                        // On top of the baseline shift it was placed with.
                        let shift = item
                            .analysis()
                            .extra_attrs()
                            .iter()
                            .filter(|a| a.type_() == pango::AttrType::Rise)
                            .find_map(|a| Some(a.downcast_ref::<pango::AttrInt>()?.value()))
                            .unwrap_or(0);
                        fallbacks.push((start, end, ascent + descent, rise + shift));
                    }
                }
            }
            if !iter.next_run() {
                break;
            }
        }
    }
    let line_height = |start: u32, end: u32, height: i32| {
        (end > start).then(|| {
            let mut attr = pango::AttrInt::new_line_height_absolute(height.max(root_height));
            attr.set_start_index(start);
            // On past the text's end, for the empty line after a final
            // break: it starts there.
            attr.set_end_index(if end as usize == s.len() {
                u32::MAX
            } else {
                end
            });
            pango::Attribute::from(attr)
        })
    };
    // The line heights and rises, in the order they are applied.
    let mut added: Vec<pango::Attribute> = Vec::new();
    // The spans are cut around the placeholders and the fallback runs, which
    // do not overlap either (a run on a placeholder is no fallback).
    let mut cuts: Vec<(u32, u32)> = placeholders
        .iter()
        .copied()
        .chain(fallbacks.iter().map(|&(a, b, _, _)| (a, b)))
        .collect();
    cuts.sort_unstable();
    for &(start, end, ascent, descent) in natural {
        let mut from = start;
        let inside = cuts[first_after(&cuts, |r| r.1, start)..]
            .iter()
            .copied()
            .take_while(|&(a, _)| a < end);
        for (a, b) in inside.chain(std::iter::once((end, end))) {
            added.extend(line_height(from, a.max(from), ascent + descent));
            from = from.max(b);
        }
    }
    for &(start, end, height, rise) in &fallbacks {
        if height > 0 {
            added.extend(line_height(start, end, height));
        }
        if rise != 0 || shifted {
            let mut attr = pango::AttrInt::new_rise(rise);
            attr.set_start_index(start);
            attr.set_end_index(end);
            added.push(attr.into());
        }
    }
    // Nothing to change: the layout stays as it was laid out above.
    if added.is_empty() {
        return;
    }
    // A list keeps its attributes by where they start, and looks for the
    // place of each one inserted from its first: with thousands of spans that
    // is most of the time to prepare them. A long one is made anew in that
    // order instead (a stable sort: an attribute goes after the ones it
    // starts with, as inserting puts it), which copies its attributes.
    let list = if added.len() < REBUILT_ATTRS {
        for attr in added {
            attrs.insert(attr);
        }
        attrs.clone()
    } else {
        let mut all = attrs.attributes();
        all.append(&mut added);
        all.sort_by_key(|a| a.start_index());
        let list = pango::AttrList::new();
        for attr in all {
            list.insert(attr);
        }
        list
    };
    // The layout may hold this very list (not a copy), so setting it again
    // would compare equal and change nothing: unset it first.
    layout.set_attributes(None);
    layout.set_attributes(Some(&list));
}

/// How glyphs are rasterized and measured: NSH's defaults, or the
/// desktop's choices when it asks for manual font rendering, as GTK's own
/// text does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FontRendering {
    /// The hint style drawn glyphs use.
    pub(crate) hint_style: pangocairo::cairo::HintStyle,
    pub(crate) antialias: pangocairo::cairo::Antialias,
    /// Hinted metrics with whole-pixel glyph positions (in layout too).
    pub(crate) hint_metrics: bool,
    /// Whether these choices came from `gtk-font-rendering=manual`.
    pub(crate) manual: bool,
}

impl Default for FontRendering {
    /// Slight hinting, gray antialiasing and unhinted metrics, so advances
    /// do not depend on the pixel grid.
    fn default() -> Self {
        FontRendering {
            hint_style: pangocairo::cairo::HintStyle::Slight,
            antialias: pangocairo::cairo::Antialias::Gray,
            hint_metrics: false,
            manual: false,
        }
    }
}

/// Whether OpenType CFF fonts should be drawn unhinted to avoid FreeType's
/// Adobe CFF stem hinter pushing horizontal strokes outside the unhinted
/// `ink_rect` used by GTK 4's GPU glyph atlas (#7295). Only applies under
/// NSH's automatic defaults when metrics are unhinted.
fn should_unhint_cff_draw(rendering: FontRendering) -> bool {
    !rendering.manual
        && !rendering.hint_metrics
        && rendering.hint_style != pangocairo::cairo::HintStyle::None
}

/// Returns `true` when an SFNT or TTC header declares OpenType CFF outlines
/// (`OTTO`). Reads at most 20 bytes.
fn is_cff_sfnt<R: std::io::Read + std::io::Seek>(mut r: R) -> bool {
    use std::io::SeekFrom;
    let mut magic = [0u8; 4];
    if r.read_exact(&mut magic).is_err() {
        return false;
    }
    if &magic == b"OTTO" {
        return true;
    }
    if &magic != b"ttcf" {
        return false;
    }
    let mut header = [0u8; 12];
    if r.read_exact(&mut header).is_err() {
        return false;
    }
    let num_fonts = u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    if num_fonts == 0 {
        return false;
    }
    let off0 = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
    if r.seek(SeekFrom::Start(u64::from(off0))).is_err() {
        return false;
    }
    let mut face_magic = [0u8; 4];
    r.read_exact(&mut face_magic).is_ok() && &face_magic == b"OTTO"
}

fn is_cff_font_file(path: &str) -> bool {
    std::fs::File::open(path).is_ok_and(is_cff_sfnt)
}

static FONT_RENDERING: Mutex<Option<FontRendering>> = Mutex::new(None);

fn font_rendering() -> FontRendering {
    FONT_RENDERING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or_default()
}

/// Reads the desktop's font rendering settings, on the main thread,
/// before an engine starts. With `gtk-font-rendering=manual` GTK draws
/// its text with `gtk-xft-hintstyle`, `gtk-xft-antialias` and
/// `gtk-hint-font-metrics`, and so does NSH; otherwise (automatic) NSH
/// keeps its defaults.
pub(crate) fn read_font_rendering() {
    let rendering = gtk::Settings::default()
        .map(|s| font_rendering_from(&s))
        .unwrap_or_default();
    *FONT_RENDERING.lock().unwrap_or_else(|e| e.into_inner()) = Some(rendering);
}

fn font_rendering_from(settings: &gtk::Settings) -> FontRendering {
    use gtk::prelude::ObjectExt;
    use pangocairo::cairo::{Antialias, HintStyle};
    let mut rendering = FontRendering::default();
    let manual = settings.find_property("gtk-font-rendering").is_some()
        && gtk::glib::EnumValue::from_value(&settings.property_value("gtk-font-rendering"))
            .is_some_and(|(_, v)| v.nick() == "manual");
    if !manual {
        return rendering;
    }
    rendering.manual = true;
    if settings.property::<i32>("gtk-xft-hinting") == 0 {
        rendering.hint_style = HintStyle::None;
    } else if let Some(style) = settings.property::<Option<String>>("gtk-xft-hintstyle") {
        rendering.hint_style = match style.as_str() {
            "hintnone" => HintStyle::None,
            "hintslight" => HintStyle::Slight,
            "hintmedium" => HintStyle::Medium,
            "hintfull" => HintStyle::Full,
            _ => rendering.hint_style,
        };
    }
    // GSK draws grayscale coverage only: subpixel stays gray, as in GTK.
    if settings.property::<i32>("gtk-xft-antialias") == 0 {
        rendering.antialias = Antialias::None;
    }
    if settings.find_property("gtk-hint-font-metrics").is_some() {
        rendering.hint_metrics = settings.property::<bool>("gtk-hint-font-metrics");
    }
    rendering
}

/// Font options of a context. Layout (`draw` false) is unhinted unless
/// metrics are hinted, so measuring stays resolution-independent by default.
fn font_options(rendering: FontRendering, draw: bool) -> Option<pangocairo::cairo::FontOptions> {
    use pangocairo::cairo::{HintMetrics, HintStyle};
    let mut options = pangocairo::cairo::FontOptions::new().ok()?;
    options.set_hint_metrics(if rendering.hint_metrics {
        HintMetrics::On
    } else {
        HintMetrics::Off
    });
    options.set_hint_style(if draw || rendering.hint_metrics {
        rendering.hint_style
    } else {
        HintStyle::None
    });
    options.set_antialias(rendering.antialias);
    Some(options)
}

fn context(font_map: &pango::FontMap, rendering: FontRendering, draw: bool) -> pango::Context {
    let context = font_map.create_context();
    pangocairo::functions::context_set_font_options(
        &context,
        font_options(rendering, draw).as_ref(),
    );
    context.set_round_glyph_positions(rendering.hint_metrics);
    context
}

/// The height of a line of `font` and its line gap, as a text is measured.
/// A widget's own context may round them: GTK 4.14 hints its metrics.
pub(crate) fn line_height_and_gap(
    font_map: &pango::FontMap,
    font: &pango::FontDescription,
) -> (f32, f32) {
    let context = context(font_map, font_rendering(), false);
    let metrics = context.metrics(Some(font), None);
    let height = metrics.ascent() + metrics.descent();
    let pixels = |units: i32| units as f32 / pango::SCALE as f32;
    (pixels(height), pixels((metrics.height() - height).max(0)))
}

/// `PangoLogAttr::is_line_break` and `is_mandatory_break`: the first two
/// bits of each attribute (a `guint` of bit fields, which the bindings do
/// not expose; low bits first on little-endian targets).
const LINE_BREAK: u32 = 1;
const MANDATORY_BREAK: u32 = 1 << 1;

/// The layout's character attributes (one more than its characters), as
/// the `guint` of bit fields each one is.
///
/// # Safety
///
/// The slice is Pango's own array: the layout must not change (text,
/// width, attributes) while it is alive.
unsafe fn log_attrs(layout: &pango::Layout) -> &[u32] {
    const _: () = assert!(std::mem::size_of::<u32>() == 4);
    let mut n = 0;
    // SAFETY: Pango keeps the array alive until the layout changes (the
    // caller's promise), and
    // each `PangoLogAttr` is one `guint` of bit fields (is_line_break first).
    unsafe {
        let ptr = pango::ffi::pango_layout_get_log_attrs_readonly(
            glib::translate::ToGlibPtr::to_glib_none(layout).0,
            &mut n,
        );
        if ptr.is_null() || n <= 0 {
            return &[];
        }
        std::slice::from_raw_parts(ptr.cast::<u32>(), n as usize)
    }
}

impl PangoTextEngine {
    /// The metrics of the font around attachment `a` of `text` (its
    /// placeholder's), which its `verticalAlign` places it against.
    fn attachment_font(
        &self,
        context: &pango::Context,
        text: &AttributedText,
        a: &nsh_core::TextAttachment,
    ) -> nsh_core::FontExtent {
        let style = text
            .span_at(a.index)
            .map_or_else(Default::default, |s| s.style);
        let desc = font_description(&style, &self.ui_family);
        let FontMetrics {
            ascent, descent, ..
        } = self.natural_metrics(context, &desc);
        let size = style.font_size.0;
        let x = context
            .load_font(&desc)
            .map_or(size * X_HEIGHT, |f| cap_and_x_height(&f, size).1);
        nsh_core::FontExtent::new(
            Points(from_pango(ascent)),
            Points(from_pango(descent)),
            Points(x),
        )
    }

    /// Ascent, descent and line gap of the font `desc` names (its primary
    /// face, not fallbacks), in Pango units; cached.
    fn natural_metrics(
        &self,
        context: &pango::Context,
        desc: &pango::FontDescription,
    ) -> FontMetrics {
        if let Some(&m) = self.line_heights.borrow().get(desc) {
            return m;
        }
        let metrics = context.metrics(Some(desc), None);
        let (ascent, descent) = (metrics.ascent(), metrics.descent());
        let m = FontMetrics {
            ascent,
            descent,
            gap: (metrics.height() - ascent - descent).max(0),
        };
        self.line_heights.borrow_mut().insert(desc.clone(), m);
        m
    }

    /// Made on the engine thread; `ui_family` is the family of the system
    /// font ([`ui_family`], read on the main thread).
    pub(crate) fn new(ui_family: Arc<str>) -> Self {
        let font_map = measure_font_map();
        let files = FONT_FILES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !files.is_empty()
            && let Err(err) = set_font_files(&font_map, &files)
        {
            log::warn!("cannot load app fonts: {err}");
        }
        let rendering = font_rendering();
        let ltr = context(&font_map, rendering, false);
        ltr.set_base_dir(pango::Direction::Ltr);
        let rtl = context(&font_map, rendering, false);
        rtl.set_base_dir(pango::Direction::Rtl);
        PangoTextEngine {
            font_map,
            ltr,
            rtl,
            ui_family,
            fonts: RefCell::default(),
            line_heights: RefCell::default(),
            ltr_pool: Rc::default(),
            rtl_pool: Rc::default(),
        }
    }

    /// What runs in `font`, asked for at `size` points, are drawn with.
    fn font_info(&self, font: &pango::Font, size: f32) -> Arc<FontInfo> {
        let key = (font.clone(), size.to_bits());
        if let Some(info) = self.fonts.borrow().get(&key) {
            return info.clone();
        }
        let mut desc = font.describe_with_absolute_size();
        // A bitmap font (color emoji) describes its strike's size; it is
        // scaled to the size asked for.
        desc.set_absolute_size(f64::from(size) * f64::from(pango::SCALE));
        let metrics = font.metrics(None);
        let mut desc = desc.to_str().to_string();
        if let Some(file) = font_file_of(font) {
            desc.push('\n');
            desc.push_str(&file);
        }
        let info = Arc::new(FontInfo {
            desc: desc.into(),
            size,
            // Where the browser puts it (`TextDecoration::auto_underline`),
            // its top y up from the baseline: descenders crossing the line
            // are skipped where it is drawn (`decorate`).
            underline: {
                let (top, thickness) = nsh_core::TextDecoration::auto_underline(size, None);
                (-top, thickness)
            },
            strikethrough: (
                from_pango(metrics.strikethrough_position()),
                from_pango(metrics.strikethrough_thickness()),
            ),
            cap_x: cap_and_x_height(font, size),
            extents: (from_pango(metrics.ascent()), from_pango(metrics.descent())),
        });
        let mut fonts = self.fonts.borrow_mut();
        // Bounded: animated font sizes make new fonts every frame.
        if fonts.len() >= 256 {
            fonts.clear();
        }
        fonts.insert(key, info.clone());
        info
    }

    /// Sets `p`'s layout up for `width` (`None`: unbounded) and returns
    /// how many of its lines show.
    /// Measures the fallback runs' rises again when the lines may start
    /// with other runs than when they were measured (another width).
    fn refresh_natural(p: &Prepared) {
        let Some(n) = &p.natural else {
            return;
        };
        let layout = &p.layout;
        let key = (layout.width(), layout.text().len() as i32);
        if p.natural_for.replace(key) == key {
            return;
        }
        let Some(attrs) = n.attrs.copy() else {
            return;
        };
        layout.set_attributes(Some(&attrs));
        let text = layout.text();
        natural_line_heights(
            layout,
            &attrs,
            &text,
            &n.natural,
            &n.placeholders,
            n.root_height,
            (&n.fixed, n.strut_box, n.shifted),
        );
    }

    /// [`Prepared::same_breaks`] for `layout`, laid out at its width:
    /// from the right edge of its widest line up to (not including) the
    /// narrowest width the first word of some line would fit at the end
    /// of the line before it. Only for lines placed from the left edge
    /// (left aligned, not justified, all left to right) that each end at
    /// a break opportunity, so a width in the range moves and breaks none
    /// of them.
    fn same_breaks(layout: &pango::Layout) -> Option<(i32, i32)> {
        if layout.alignment() != pango::Alignment::Left || layout.is_justify() {
            return None;
        }
        let text = layout.text();
        if cfg!(target_endian = "big") || !single_spaces(&text) {
            return None;
        }
        // SAFETY: nothing here changes the layout while `attrs` is alive.
        let attrs = unsafe { log_attrs(layout) };
        let mut iter = layout.iter();
        let mut right = 0;
        let mut until = i32::MAX;
        let mut prev_right: Option<i32> = None;
        loop {
            let line = iter.line_readonly()?;
            if line.resolved_direction() != pango::Direction::Ltr {
                return None;
            }
            let start = line.start_index().max(0) as usize;
            if let Some(prev) = prev_right {
                // The line before broke here: it must be a break
                // opportunity (not a word broken by characters), and,
                // unless the break is a new paragraph's, the line's first
                // word must not have fit after it.
                let mut ci = text.get(..start)?.chars().count();
                let at = *attrs.get(ci)?;
                if at & LINE_BREAK == 0 {
                    return None;
                }
                if at & MANDATORY_BREAK != 0 {
                    let (_, logical) = iter.line_extents();
                    let r = logical.x() + logical.width();
                    right = right.max(r);
                    prev_right = Some(r);
                    if !iter.next_line() {
                        return (right < until).then_some((right, until));
                    }
                    continue;
                }
                let end = (start + line.length().max(0) as usize).min(text.len());
                let mut word_end = start;
                let mut chars = text.get(start..end)?.char_indices().peekable();
                while let Some((off, c)) = chars.next() {
                    ci += 1;
                    let next = start + off + c.len_utf8();
                    if !c.is_whitespace() {
                        word_end = next;
                    }
                    if attrs.get(ci).is_some_and(|a| a & LINE_BREAK != 0) || chars.peek().is_none()
                    {
                        break;
                    }
                }
                let word = line.index_to_x(word_end as i32, false);
                until = until.min(prev + word);
            }
            let (_, logical) = iter.line_extents();
            let r = logical.x() + logical.width();
            right = right.max(r);
            prev_right = Some(r);
            if !iter.next_line() {
                return (right < until).then_some((right, until));
            }
        }
    }

    /// Breaks `p`'s lines from its [`Reflow`] at `width` (Pango units)
    /// into [`Prepared::reflowed`], once its width has changed (the first
    /// change shapes it once on a single line), and returns how many there
    /// are. The lines' buffer is reused from width to width.
    fn reflow_lines(&self, p: &Prepared, width: i32) -> Option<usize> {
        if width < 0 {
            return None;
        }
        if let Some(r) = p.reflowed.borrow().as_ref()
            && r.width == width
        {
            return Some(r.lines.len());
        }
        let layout = &p.layout;
        if p.reflow.get().is_none() && (layout.width() < 0 || layout.width() == width) {
            // Not yet resized: Pango's own layout serves this width.
            return None;
        }
        let reflow = p.reflow.get_or_init(|| self.make_reflow(p)).as_ref()?;
        let mut reflowed = p.reflowed.borrow_mut();
        let r = reflowed.get_or_insert_with(|| Reflowed {
            width,
            lines: Vec::new(),
        });
        if !reflow.lines(width, &mut r.lines) {
            *reflowed = None;
            return None;
        }
        r.width = width;
        Some(r.lines.len())
    }

    /// [`Reflow`] for `p` when it qualifies; leaves its layout without a
    /// width.
    fn make_reflow(&self, p: &Prepared) -> Option<Reflow> {
        let layout = &p.layout;
        if p.no_wrap
            || p.max_lines > 0
            || p.slack != 0
            || p.flush != 0.0
            || p.paragraphs.is_some()
            || !p.attachments.is_empty()
            || layout.is_justify()
            || layout.indent() != 0
            || layout.alignment() != pango::Alignment::Left
            || cfg!(target_endian = "big")
        {
            return None;
        }
        let text = layout.text();
        // Runs of whitespace (and whitespace at the end) break as Pango
        // measures them, not as one hanging space: left to Pango.
        if text.is_empty() || text.contains(['\t', '\u{AD}']) || !single_spaces(&text) {
            return None;
        }
        p.same_breaks.set(None);
        layout.set_width(-1);
        // The fallback runs' rises for a single line: each covers its whole
        // run, as they cover each piece of it at any width.
        Self::refresh_natural(p);
        if layout.line_count() != 1 {
            return None;
        }
        let line = layout.line_readonly(0)?;
        if line.resolved_direction() != pango::Direction::Ltr
            || line.start_index() != 0
            || line.length() as usize != text.len()
        {
            return None;
        }
        let base_size = from_pango(layout.font_description().map_or(0, |d| d.size()));
        let mut iter = layout.iter();
        let baseline = iter.baseline();
        let mut runs = Vec::new();
        let mut glyphs = Vec::new();
        while let Some(run) = iter.run_readonly() {
            let item = run.item();
            let analysis = item.analysis();
            // Pango moves each run of a line onto the baseline of the
            // line's first run, by the baseline its script uses: roman for
            // these scripts, where every font here sits on the same one
            // (checked below), so no line start moves a run.
            if analysis.level() % 2 == 1
                || analysis.flags() & (ANALYSIS_FLAG_IS_ELLIPSIS | ANALYSIS_FLAG_CENTERED_BASELINE)
                    != 0
                || !matches!(
                    analysis.script(),
                    pango::Script::Common
                        | pango::Script::Inherited
                        | pango::Script::Latin
                        | pango::Script::Greek
                        | pango::Script::Cyrillic
                )
            {
                return None;
            }
            let (mut rise, mut line_height) = (0, 0);
            for attr in analysis.extra_attrs() {
                match attr.type_() {
                    pango::AttrType::Rise => rise += attr.downcast_ref::<pango::AttrInt>()?.value(),
                    pango::AttrType::AbsoluteLineHeight => {
                        line_height = attr.downcast_ref::<pango::AttrInt>()?.value();
                    }
                    pango::AttrType::LineHeight
                    | pango::AttrType::BaselineShift
                    | pango::AttrType::Shape
                    | pango::AttrType::LetterSpacing => return None,
                    _ => {}
                }
            }
            // SAFETY: `as_ptr` points at the run's `PangoGlyphItem`; only
            // read here.
            let y_offset = unsafe { (*run.as_ptr()).y_offset };
            if y_offset != rise {
                // Fonts on different baselines: where they sit depends on
                // which run starts each line.
                return None;
            }
            // The run's box as Pango boxes it in a line
            // (`pango_layout_run_get_extents_and_height`): its glyphs'
            // logical box (the font's, whatever glyphs it holds), moved by
            // its rise, and an absolute line height spread evenly above
            // and below it.
            let (_, logical) = iter.run_extents();
            let (mut y, mut height) = (logical.y() - baseline, logical.height());
            if line_height != 0 {
                let leading = line_height - height;
                y -= leading / 2;
                height += leading;
            }
            let offset = item.offset();
            let gs = run.glyph_string();
            for (g, &cluster) in gs.glyph_info().iter().zip(gs.log_clusters()) {
                let geometry = g.geometry();
                // SAFETY: as in `layout`.
                let attr = unsafe { (*g.as_ptr()).attr.is_cluster_start } & VIS_ATTRS;
                if (g.glyph() == GLYPH_EMPTY && geometry.width() != 0)
                    || (g.glyph() != GLYPH_EMPTY && g.glyph() & GLYPH_UNKNOWN_FLAG != 0)
                {
                    return None;
                }
                let byte = (offset + cluster) as u32;
                if glyphs.last().is_some_and(|&(_, b): &(Glyph, u32)| b > byte) {
                    return None;
                }
                glyphs.push((
                    Glyph {
                        id: g.glyph(),
                        width: geometry.width(),
                        x_offset: geometry.x_offset(),
                        y_offset: geometry.y_offset(),
                        attr,
                        index: 0,
                    },
                    byte,
                ));
            }
            let size = p
                .sizes
                .get(p.sizes.partition_point(|&(end, _)| end as i32 <= offset))
                .or(p.sizes.last())
                .map_or(base_size, |&(_, size)| size);
            if runs.last().map_or(0, |r: &ReflowRun| r.end) == glyphs.len() as u32 {
                // A run without glyphs.
                return None;
            }
            runs.push(ReflowRun {
                font: self.font_info(&analysis.font(), size),
                end: glyphs.len() as u32,
                above: -y,
                below: y + height,
                shift: p.shift_at(offset),
            });
            if !iter.next_run() {
                break;
            }
        }
        if runs.is_empty() {
            return None;
        }
        // SAFETY: the layout does not change while `attrs` is alive.
        let attrs = unsafe { log_attrs(layout) };
        let mut breaks = Vec::new();
        let (mut gi, mut x, mut content) = (0usize, 0i32, 0i32);
        for (ci, (byte, c)) in text.char_indices().enumerate() {
            let byte = byte as u32;
            let mut boundary = gi == glyphs.len() || glyphs[gi].1 >= byte;
            while gi < glyphs.len() && glyphs[gi].1 < byte {
                x += glyphs[gi].0.width;
                gi += 1;
                boundary = gi == glyphs.len() || glyphs[gi].1 >= byte;
            }
            if ci > 0
                && attrs.get(ci).is_some_and(|a| a & LINE_BREAK != 0)
                && boundary
                && glyphs.get(gi).is_none_or(|g| g.1 == byte)
            {
                // A line ending in one space glyph: Pango zeroes its
                // advance.
                let trail = match (gi.checked_sub(1), text[..byte as usize].chars().next_back()) {
                    (Some(k), Some(c))
                        if c.is_whitespace()
                            && !matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
                            && glyphs[k].1 == byte - c.len_utf8() as u32
                            && (k == 0 || glyphs[k - 1].1 != glyphs[k].1) =>
                    {
                        glyphs[k].0.width
                    }
                    _ => 0,
                };
                breaks.push((byte, gi as u32, x, x, trail));
            }
            if !c.is_whitespace() {
                // The pen x after this character's glyphs.
                let next = byte + c.len_utf8() as u32;
                let mut end = x;
                let mut k = gi;
                while k < glyphs.len() && glyphs[k].1 < next {
                    end += glyphs[k].0.width;
                    k += 1;
                }
                content = content.max(end);
            }
        }
        let total = glyphs.iter().map(|g| g.0.width).sum::<i32>();
        Some(Reflow {
            runs,
            glyphs,
            breaks,
            end: (total, content),
            text_len: text.len() as u32,
        })
    }

    fn configure(&self, p: &Prepared, width: Option<f32>) -> usize {
        let layout = &p.layout;
        let ellipsize = p.max_lines > 0 && p.ellipsize != pango::EllipsizeMode::None;
        let width = match width {
            // `nowrap` text only gets a width to ellipsize at.
            Some(w) if !p.no_wrap || ellipsize => to_pango(w).max(0) + p.slack,
            _ => -1,
        };
        let wraps = !p.no_wrap && !ellipsize;
        if let Some(count) = self.reflow_lines(p, width) {
            return count;
        }
        p.reflowed.borrow_mut().take();
        let keep = wraps
            && width >= 0
            && layout.width() >= 0
            && p.same_breaks
                .get()
                .is_some_and(|(from, until)| width >= from && width < until);
        if !keep && layout.width() != width {
            p.same_breaks.set(None);
            layout.set_width(width);
        }
        if p.no_wrap || (ellipsize && p.paragraphs.is_none()) {
            // One line per paragraph (`nowrap`), or at most `max_lines`
            // (Pango limits lines per paragraph).
            layout.set_ellipsize(if ellipsize {
                p.ellipsize
            } else {
                pango::EllipsizeMode::None
            });
            layout.set_height(if p.no_wrap { -1 } else { -(p.max_lines as i32) });
            Self::refresh_natural(p);
        } else {
            if let (Some(attrs), Some(text)) = (p.joined.take(), &p.paragraphs) {
                layout.set_text(text);
                layout.set_attributes(Some(&attrs));
            }
            layout.set_ellipsize(pango::EllipsizeMode::None);
            layout.set_height(-1);
            Self::refresh_natural(p);
            if ellipsize
                && layout.line_count() > p.max_lines as i32
                && let Some(text) = &p.paragraphs
            {
                // Several paragraphs: a height limit ellipsizes across
                // them, at the bottom of the last line that shows.
                let mut iter = layout.iter();
                for _ in 1..p.max_lines {
                    iter.next_line();
                }
                let (_, bottom) = iter.line_yrange();
                // Pango only ellipsizes a line whose paragraph goes on: one
                // that ends a paragraph ends with an ellipsis instead of
                // the rest of the text (byte offsets up to it hold).
                if let Some(line) = iter.line_readonly() {
                    let end = (line.start_index() + line.length()).max(0) as usize;
                    if text.get(end..).is_some_and(|rest| separator_len(rest) > 0) {
                        let mut cut = String::with_capacity(end + 3);
                        cut.push_str(&text[..end]);
                        cut.push('\u{2026}');
                        layout.set_text(&cut);
                        // The ellipsis stands where the break did, and is
                        // three bytes long: an attribute that ended or began
                        // after a break of one would split it, and its pieces
                        // draw as missing glyphs.
                        let attrs = layout.attributes().unwrap_or_default();
                        if let Some(cut) = attrs.copy() {
                            cut.update(end as i32 + 1, 0, 2);
                            layout.set_attributes(Some(&cut));
                        }
                        p.joined.replace(Some(attrs));
                    }
                }
                layout.set_ellipsize(p.ellipsize);
                layout.set_height(bottom);
            }
        }
        let count = layout.line_count().max(0) as usize;
        if wraps && layout.width() >= 0 && p.same_breaks.get().is_none() {
            p.same_breaks.set(Self::same_breaks(layout));
        }
        match p.max_lines {
            0 => count,
            n => count.min(n as usize),
        }
    }
}

impl TextEngine for PangoTextEngine {
    type Prepared = Prepared;

    fn prepare(&self, text: &AttributedText) -> Prepared {
        self.prepare_aligned(text, &nsh_core::AttachmentAlignments::default())
    }

    fn prepare_with(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        options: &nsh_core::TextOptions,
    ) -> Prepared {
        let prepared = self.prepare_aligned(text, alignments);
        // CSS's `text-indent`: Pango starts the first line of each paragraph
        // (each line break of the text) `indent` in from the layout's edge.
        // `TextOptions` has dropped a value that is not positive: Pango's
        // negative indent is the opposite, a hanging indent of the lines
        // after the first (its documentation), not CSS's first line
        // outdented into the margin.
        if let Some(indent) = options.indent {
            prepared.layout.set_indent(to_pango(indent.0));
        }
        prepared
    }

    fn prepare_aligned(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> Prepared {
        let s = text.text.as_str();
        let rtl = match text.writing_direction {
            Some(rtl) => rtl,
            None => match pango::find_base_dir(s) {
                pango::Direction::Rtl => true,
                pango::Direction::Ltr => false,
                _ => text.rtl,
            },
        };
        let (context, pool) = if rtl {
            (&self.rtl, &self.rtl_pool)
        } else {
            (&self.ltr, &self.ltr_pool)
        };
        let layout = match pool.borrow_mut().pop() {
            Some(layout) => {
                // Back to a new layout's settings that the code below and
                // `configure` do not set every time.
                layout.set_attributes(None);
                layout.set_width(-1);
                layout.set_height(-1);
                layout.set_ellipsize(pango::EllipsizeMode::None);
                layout.set_indent(0);
                layout
            }
            None => pango::Layout::new(context),
        };
        layout.set_text(s);
        layout.set_wrap(pango::WrapMode::WordChar);
        // Paragraph directions from their content (unless set); lines are
        // aligned in absolute terms below, which Pango only swaps for
        // paragraphs against the base direction.
        layout.set_auto_dir(text.writing_direction.is_none());
        let (alignment, justify) = match text.align {
            // React Native: the right side in right-to-left layouts.
            TextAlign::Auto if text.rtl || rtl => (pango::Alignment::Right, false),
            TextAlign::Auto | TextAlign::Left => (pango::Alignment::Left, false),
            TextAlign::Center => (pango::Alignment::Center, false),
            TextAlign::Right => (pango::Alignment::Right, false),
            TextAlign::Justify if rtl => (pango::Alignment::Right, true),
            TextAlign::Justify => (pango::Alignment::Left, true),
        };
        layout.set_alignment(alignment);
        layout.set_justify(justify);

        let attrs = pango::AttrList::new();
        let mut hyphens = pango::AttrInt::new_insert_hyphens(false);
        hyphens.set_start_index(0);
        hyphens.set_end_index(u32::MAX);
        attrs.insert(hyphens);
        let root_strut = text.paragraph_strut_or_first();
        layout.set_font_description(Some(&font_description(&root_strut, &self.ui_family)));
        let root_height = if root_strut.line_height.0 > 0.0 {
            to_pango(root_strut.line_height.0)
        } else {
            0
        };
        let mut strut_box = None;
        let strut = if root_height > 0 {
            let desc = font_description(&root_strut, &self.ui_family);
            let FontMetrics {
                ascent, descent, ..
            } = self.natural_metrics(context, &desc);
            let up = ascent + (root_height - ascent - descent) / 2;
            strut_box = Some((up, root_height - up));
            Some((from_pango(up), root_strut.font_size.0))
        } else {
            None
        };
        if s.is_empty() {
            // No span sets the height of its one line. Pango reads the
            // attributes at a line's start, past the text's end here.
            let height = if root_height > 0 {
                root_height
            } else {
                let desc = font_description(&root_strut, &self.ui_family);
                let (up, down) = self.natural_metrics(context, &desc).line_box();
                up + down
            };
            let mut attr = pango::AttrInt::new_line_height_absolute(height);
            attr.set_start_index(0);
            attr.set_end_index(u32::MAX);
            attrs.insert(attr);
        }
        // The attachments' placeholders (byte ranges): they make their
        // line as tall as they are.
        let mut placeholders = Vec::with_capacity(text.attachments.len());
        let mut at = (0usize, 0u32);
        for a in &text.attachments {
            let start = utf16_to_byte(s, at, a.index);
            at = (start, a.index);
            let end = start + s[start..].chars().next().map_or(0, char::len_utf8);
            placeholders.push((start as u32, end as u32));
        }
        let mut sizes = Vec::with_capacity(text.spans.len());
        // Spans on their font's natural line height: byte range, and what
        // the line takes above and below the baseline.
        let mut natural = Vec::new();
        // Spans on the root's line height (byte ranges).
        let mut fixed = Vec::new();
        let shifted = text
            .spans
            .iter()
            .any(|s| s.start < s.end && s.style.baseline_shift != Points::ZERO);
        let mut shifts = Vec::new();
        let mut at = (0usize, 0u32);
        for span in &text.spans {
            let start = utf16_to_byte(s, at, span.start);
            let end = utf16_to_byte(s, (start, span.start), span.end);
            at = (end, span.end);
            sizes.push((end as u32, span.style.font_size.0));
            if shifted {
                shifts.push((end as u32, span.style.baseline_shift.0));
            }
            if start >= end {
                continue;
            }
            let (start, end) = (start as u32, end as u32);
            let style = &span.style;
            let insert = |mut attr: pango::Attribute| {
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            };
            let mut desc = font_description(style, &self.ui_family);
            if style.font_variation_settings == Default::default()
                && root_strut.font_variation_settings != Default::default()
            {
                // Unset, they would be the base font's.
                desc.set_variations(Some(""));
            }
            insert(pango::AttrFontDesc::new(&desc).into());
            if style.letter_spacing.0 != 0.0 {
                insert(pango::AttrInt::new_letter_spacing(to_pango(style.letter_spacing.0)).into());
            }
            // Lines are as tall as the span's own font
            // ([`natural_line_heights`]): a fallback font (CJK, emoji) must
            // not grow them, or an input grows when the user types Chinese
            // (UIKit keeps the font's line height too).
            if style.baseline_shift != Points::ZERO {
                let shift = to_pango(style.baseline_shift.0);
                insert(pango::AttrInt::new_rise(shift).into());
                let (up, down) = shifted_box(
                    self.natural_metrics(context, &desc),
                    shift,
                    style.line_height.0 > 0.0,
                    strut_box.unwrap_or_default(),
                );
                natural.push((start, end, up, down));
            } else if style.line_height.0 > 0.0 {
                // Not on the attachments' placeholders: Pango gives every
                // run under it exactly that height, so an attachment
                // taller than the line would not grow it. Their shapes
                // reserve the line's own box instead (below).
                let height = to_pango(style.line_height.0).max(root_height);
                if height == root_height {
                    fixed.push((start, end));
                }
                let mut from = start;
                for (a, b) in placeholders[first_after(&placeholders, |r| r.1, start)..]
                    .iter()
                    .copied()
                    .take_while(|&(a, _)| a < end)
                    .chain(std::iter::once((end, end)))
                {
                    if a > from {
                        let mut attr = pango::AttrInt::new_line_height_absolute(height);
                        attr.set_start_index(from);
                        // On past the text's end, for the empty line after
                        // a final break: it starts there.
                        attr.set_end_index(if a as usize == s.len() { u32::MAX } else { a });
                        attrs.insert(attr);
                    }
                    from = from.max(b);
                }
            } else {
                let (up, down) = self.natural_metrics(context, &desc).line_box();
                natural.push((start, end, up, down));
            }
            use std::fmt::Write;
            let mut features = String::new();
            for (tag, value) in style.font_feature_settings.effective(style.font_variant) {
                if !features.is_empty() {
                    features.push(',');
                }
                let tag = std::str::from_utf8(&tag).expect("validated ASCII tag");
                let _ = write!(features, "{tag}={value}");
            }
            if !features.is_empty() {
                insert(pango::AttrFontFeatures::new(&features).into());
            }
        }
        let mut attachments = Vec::with_capacity(text.attachments.len());
        let mut attachment_extents = Vec::with_capacity(text.attachments.len());
        let mut at = (0usize, 0u32);
        for a in &text.attachments {
            let start = utf16_to_byte(s, at, a.index);
            at = (start, a.index);
            let end = start + s[start..].chars().next().map_or(0, char::len_utf8);
            // Placed by its `verticalAlign` in its placeholder's font, as
            // the other platforms place them: the ink is the attachment,
            // the logical rectangle what its line reserves.
            let font = if alignments.get(a.index) == nsh_core::VerticalAlign::Baseline {
                nsh_core::FontExtent::default()
            } else {
                self.attachment_font(context, text, a)
            };
            // By the baseline of its own text where it has one.
            let top = alignments.ascent(a, font);
            let (up, down) = alignments.extent(a, font);
            let (mut up, mut down) = (to_pango(up.0), to_pango(down.0));
            // With a fixed `lineHeight`, at least the box the text's runs
            // take (their font with the line height spread evenly above and
            // below, as Pango spreads it): the line grows only where the
            // attachment reaches past that box, as a replaced inline box
            // grows a CSS line.
            let style = text
                .span_at(a.index)
                .map_or_else(Default::default, |s| s.style);
            let reserve = |style: &ResolvedTextStyle, height: f32| {
                let desc = font_description(style, &self.ui_family);
                let FontMetrics {
                    ascent, descent, ..
                } = self.natural_metrics(context, &desc);
                let height = to_pango(height);
                let above = ascent + (height - ascent - descent) / 2;
                (above, height - above)
            };
            if root_strut.line_height.0 > 0.0 {
                let (above, below) = reserve(&root_strut, root_strut.line_height.0);
                up = up.max(above);
                down = down.max(below);
            }
            if style.line_height.0 > 0.0 {
                let (above, below) = reserve(&style, style.line_height.0);
                up = up.max(above);
                down = down.max(below);
            }
            let ink = pango::Rectangle::new(
                0,
                -to_pango(top.0),
                to_pango(a.width.0),
                to_pango(a.height.0),
            );
            let logical = pango::Rectangle::new(0, -up, to_pango(a.width.0), up + down);
            let mut shape = pango::AttrShape::new(&ink, &logical);
            shape.set_start_index(start as u32);
            shape.set_end_index(end as u32);
            attrs.insert(shape);
            attachments.push((start as u32, top.0));
            attachment_extents.push((a.index, a.width.0));
        }
        if let Some(locale) = text.locale {
            let lang = pango::Language::from_string(locale.as_str());
            attrs.insert(pango::AttrLanguage::new(&lang));
        }
        layout.set_attributes(Some(&attrs));
        let base = ((!s.is_ascii() && (!natural.is_empty() || strut_box.is_some()))
            || (strut_box.is_some() && fixed.len() > 1))
            .then(|| attrs.copy())
            .flatten();
        natural_line_heights(
            &layout,
            &attrs,
            s,
            &natural,
            &placeholders,
            root_height,
            (&fixed, strut_box, shifted),
        );
        let natural = base.map(|attrs| NaturalHeights {
            attrs,
            natural,
            placeholders,
            root_height,
            fixed,
            strut_box,
            shifted,
        });
        let natural_for = Cell::new((layout.width(), layout.text().len() as i32));
        let flush = match alignment {
            pango::Alignment::Center => 0.5,
            pango::Alignment::Right => 1.0,
            _ => 0.0,
        };
        Prepared {
            layout,
            utf16: utf16_offsets(s),
            strut,
            attachments,
            attachment_extents,
            max_lines: text.max_lines,
            ellipsize: match text.ellipsize {
                EllipsizeMode::Head => pango::EllipsizeMode::Start,
                EllipsizeMode::Middle => pango::EllipsizeMode::Middle,
                EllipsizeMode::Tail => pango::EllipsizeMode::End,
                EllipsizeMode::Clip => pango::EllipsizeMode::None,
            },
            no_wrap: text.no_wrap,
            natural_for,
            natural,
            same_breaks: Cell::new(None),
            reflow: std::cell::OnceCell::new(),
            reflowed: RefCell::new(None),
            paragraphs: (text.max_lines > 0
                && text.ellipsize != EllipsizeMode::Clip
                && s.contains(['\n', '\r', '\u{2029}']))
            .then(|| s.into()),
            joined: RefCell::new(None),
            sizes,
            shifts,
            slack: text
                .spans
                .iter()
                .map(|s| to_pango(s.style.letter_spacing.0.abs()))
                .max()
                .unwrap_or(0),
            flush,
            pool: pool.clone(),
        }
    }

    fn measure(&self, prepared: &Prepared, max_width: Option<Points>) -> Size<Points> {
        let max_width = max_width.map(|m| m.0);
        let shown = self.configure(prepared, max_width);
        let mut width = 0i32;
        let mut bottom = 0i32;
        if let Some(r) = prepared.reflowed.borrow().as_ref()
            && let Some(Some(_)) = prepared.reflow.get()
        {
            for line in &r.lines {
                width = width.max(line.width);
                bottom += line.above + line.below;
            }
            let mut width = from_pango(width).ceil();
            if let Some(max) = max_width {
                width = width.min(max.max(0.0));
            }
            return Size::new(Points(width), Points(from_pango(bottom)));
        }
        let mut iter = prepared.layout.iter();
        for n in 0..shown {
            if n > 0 && !iter.next_line() {
                break;
            }
            let (_, logical) = iter.line_extents();
            width = width.max(logical.width());
            bottom = iter.line_yrange().1;
        }
        let mut width = from_pango(width).ceil();
        if let Some(max) = max_width
            && !prepared.no_wrap
        {
            width = width.min(max.max(0.0));
        }
        Size::new(Points(width), Points(from_pango(bottom)))
    }

    fn draws_colors_from_text(&self) -> bool {
        // Colors and decorations are read from the drawn text's spans.
        true
    }

    fn breaks_lines_greedily(&self) -> bool {
        true
    }

    fn first_baseline(&self, prepared: &Prepared, width: Points) -> Option<Points> {
        // Typeset at the size it measures `width` wide, as the text is laid
        // out: the baseline of its first line (the line's, as a line of
        // only a break or an inline view has no runs).
        let layout = self.layout(prepared, self.measure(prepared, Some(width)));
        let layout = layout.downcast::<LinuxLayout>()?;
        Some(Points(layout.lines.first()?.baseline))
    }

    fn layout(&self, prepared: &Prepared, size: Size<Points>) -> TextLayout {
        let shown = self.configure(prepared, Some(size.width.0));
        let layout = &prepared.layout;
        let utf16 = &prepared.utf16;
        let at = |byte: i32| utf16[(byte.max(0) as usize).min(utf16.len() - 1)];
        let base_size = from_pango(layout.font_description().map_or(0, |d| d.size()));
        // Lines Pango did not align in the box (no width) move as a block;
        // lines it aligned in the box with the slack move back.
        let dx = if layout.width() < 0 {
            let (_, logical) = layout.extents();
            (size.width.0 - from_pango(logical.width())).max(0.0) * prepared.flush
        } else {
            (Points(-from_pango(prepared.slack) * prepared.flush)).0
        };
        let mut out = LinuxLayout {
            attachments: vec![None; prepared.attachments.len()],
            attachment_extents: prepared.attachment_extents.clone(),
            ..LinuxLayout::default()
        };
        let reflowed = prepared.reflowed.borrow();
        let fast = reflowed
            .as_ref()
            .zip(prepared.reflow.get().and_then(Option::as_ref));
        if let Some((r, reflow)) = fast {
            let mut top = 0i32;
            // The run holding the first glyph of the line.
            let mut k = 0usize;
            for line in &r.lines {
                let (g0, g1) = line.glyphs;
                let baseline = from_pango(top + line.above);
                let first = out.runs.len();
                // The space the line breaks after is zeroed (Pango's
                // final space), which its width leaves out.
                let advance: i32 = reflow.glyphs[g0 as usize..g1 as usize]
                    .iter()
                    .map(|g| g.0.width)
                    .sum();
                while reflow.runs[k].end <= g0 {
                    k += 1;
                }
                let (mut x, mut em, mut cap_x) = (0i32, 0.0f32, None);
                let (mut j, mut from) = (k, g0);
                while from < g1 {
                    let run = &reflow.runs[j];
                    let to = run.end.min(g1);
                    let mut glyphs: Vec<Glyph> = reflow.glyphs[from as usize..to as usize]
                        .iter()
                        .map(|&(g, b)| Glyph {
                            index: at(b as i32),
                            ..g
                        })
                        .collect();
                    if to == g1
                        && advance != line.width
                        && let Some(last) = glyphs.last_mut()
                    {
                        last.width = 0;
                        last.id = GLYPH_EMPTY;
                    }
                    let start = x;
                    let baseline = baseline - run.shift;
                    x += glyphs.iter().map(|g| g.width).sum::<i32>();
                    let font = &run.font;
                    if font.size > em {
                        em = font.size;
                        cap_x = Some(font.cap_x);
                    }
                    match out.runs[first..].last_mut() {
                        // Pango's runs, merged where the font goes on.
                        Some(last)
                            if Arc::ptr_eq(&last.font, font) && last.baseline == baseline =>
                        {
                            last.glyphs.extend(glyphs);
                            last.end = from_pango(x);
                        }
                        _ => out.runs.push(Run {
                            font: font.clone(),
                            x: from_pango(start),
                            end: from_pango(x),
                            baseline,
                            rtl: false,
                            ellipsis: false,
                            glyphs,
                        }),
                    }
                    (j, from) = (j + 1, to);
                }
                let (cap_height, x_height) =
                    cap_x.unwrap_or((base_size * CAP_HEIGHT, base_size * X_HEIGHT));
                let height = line.above + line.below;
                out.lines.push(Line {
                    info: TextLine {
                        text: String::new(),
                        start: at(line.bytes.0 as i32),
                        end: at(line.bytes.1 as i32),
                        x: Points(0.0),
                        y: Points(from_pango(top)),
                        width: Points(from_pango(line.width)),
                        height: Points(from_pango(height)),
                        ascender: Points(from_pango(line.above)),
                        descender: Points(from_pango(line.below)),
                        cap_height: Points(cap_height),
                        x_height: Points(x_height),
                    },
                    runs: first..out.runs.len(),
                    baseline,
                    edges: OnceLock::new(),
                });
                top += height;
            }
        }
        let mut iter = layout.iter();
        for n in 0..if fast.is_some() { 0 } else { shown } {
            if n > 0 && !iter.next_line() {
                break;
            }
            let Some(line) = iter.line_readonly() else {
                break;
            };
            let (_, logical) = iter.line_extents();
            let (top, bottom) = iter.line_yrange();
            let baseline = from_pango(iter.baseline());
            let first = out.runs.len();
            let mut x = from_pango(logical.x()) + dx;
            // Cap and x height of the line's largest font.
            let mut em = 0.0f32;
            let mut cap_x = None;
            for run in line.runs() {
                let item = run.item();
                let glyphs = run.glyph_string();
                let width = from_pango(glyphs.width());
                let offset = item.offset();
                let infos = glyphs.glyph_info();
                if infos.len() == 1
                    && infos[0].glyph() == GLYPH_EMPTY
                    && let Some(i) = prepared
                        .attachments
                        .iter()
                        .position(|&(b, _)| b as i32 == offset)
                {
                    out.attachments[i] = Some((x, baseline - prepared.attachments[i].1));
                    x += width;
                    continue;
                }
                let size = prepared
                    .sizes
                    .get(
                        prepared
                            .sizes
                            .partition_point(|&(end, _)| end as i32 <= offset),
                    )
                    .or(prepared.sizes.last())
                    .map_or(base_size, |&(_, size)| size);
                let font = self.font_info(&item.analysis().font(), size);
                let baseline = baseline - prepared.shift_at(offset);
                let rtl = item.analysis().level() % 2 == 1;
                let ellipsis = item.analysis().flags() & ANALYSIS_FLAG_IS_ELLIPSIS != 0;
                if font.size > em {
                    em = font.size;
                    cap_x = Some(font.cap_x);
                }
                let clusters = glyphs.log_clusters();
                let glyphs = infos
                    .iter()
                    .zip(clusters)
                    .map(|(g, &cluster)| {
                        let geometry = g.geometry();
                        // SAFETY: `as_ptr` points at the `PangoGlyphInfo`
                        // this borrowed `GlyphInfo` wraps; only read here.
                        let attr = unsafe { (*g.as_ptr()).attr.is_cluster_start } & VIS_ATTRS;
                        Glyph {
                            id: g.glyph(),
                            width: geometry.width(),
                            x_offset: geometry.x_offset(),
                            y_offset: geometry.y_offset(),
                            attr,
                            index: at(offset + cluster),
                        }
                    })
                    .collect::<Vec<_>>();
                match out.runs[first..].last_mut() {
                    // Pango splits CJK text into a run per character.
                    Some(last)
                        if Arc::ptr_eq(&last.font, &font)
                            && last.end == x
                            && last.baseline == baseline
                            && last.rtl == rtl
                            && last.ellipsis == ellipsis =>
                    {
                        last.glyphs.extend(glyphs);
                        last.end = x + width;
                    }
                    _ => out.runs.push(Run {
                        font,
                        x,
                        end: x + width,
                        baseline,
                        rtl,
                        glyphs,
                        ellipsis,
                    }),
                }
                x += width;
            }
            let freed = if prepared.ellipsize == pango::EllipsizeMode::End {
                drop_space_before_ellipsis(&mut out.runs, first, &layout.text(), prepared.flush)
            } else {
                0.0
            };
            let start = line.start_index();
            let (top, bottom) = (from_pango(top), from_pango(bottom));
            let (cap_height, x_height) =
                cap_x.unwrap_or((base_size * CAP_HEIGHT, base_size * X_HEIGHT));
            out.lines.push(Line {
                info: TextLine {
                    text: String::new(),
                    start: at(start),
                    end: at(start + line.length()),
                    x: Points(from_pango(logical.x()) + dx + freed * prepared.flush),
                    y: Points(top),
                    width: Points(from_pango(logical.width()) - freed),
                    height: Points(bottom - top),
                    ascender: Points(baseline - from_pango(logical.y())),
                    descender: Points(from_pango(logical.y() + logical.height()) - baseline),
                    cap_height: Points(cap_height),
                    x_height: Points(x_height),
                },
                runs: first..out.runs.len(),
                baseline,
                edges: OnceLock::new(),
            });
        }
        if let Some((strut_up, strut_size)) = prepared.strut {
            for line in &mut out.lines {
                let current = line.baseline - line.info.y.0;
                if current >= strut_up - 0.01 {
                    continue;
                }
                let runs = &out.runs[line.runs.clone()];
                // Attachments reserve the strut themselves; larger fonts
                // and ellipsis lines keep the layout they already had.
                let large = runs.iter().any(|r| r.font.size > strut_size + 0.01);
                let ellipsis = runs.iter().any(|r| r.ellipsis);
                let attachment = prepared
                    .attachment_extents
                    .iter()
                    .any(|&(at, _)| at >= line.info.start && at < line.info.end);
                if large || ellipsis || attachment {
                    continue;
                }
                let delta = strut_up - current;
                line.baseline += delta;
                line.info.ascender += Points(delta);
                line.info.descender = Points((line.info.descender.0 - delta).max(0.0));
                for run in &mut out.runs[line.runs.clone()] {
                    run.baseline += delta;
                }
            }
        }
        TextLayout(Arc::new(out))
    }

    fn lines(&self, layout: &TextLayout) -> Vec<TextLine> {
        layout.downcast::<LinuxLayout>().map_or_else(Vec::new, |l| {
            l.lines.iter().map(|l| l.info.clone()).collect()
        })
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<nsh_core::Point<Points>>> {
        layout.downcast::<LinuxLayout>().map_or_else(Vec::new, |l| {
            l.attachments
                .iter()
                .map(|a| a.map(|(x, y)| nsh_core::geometry::point(Points(x), Points(y))))
                .collect()
        })
    }

    fn hit_test(
        &self,
        layout: &TextLayout,
        point: nsh_core::geometry::Point<Points>,
    ) -> TextPosition {
        layout
            .downcast::<LinuxLayout>()
            .map_or_else(TextPosition::default, |l| l.hit_test(point.x.0, point.y.0))
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        layout.downcast::<LinuxLayout>()?.caret_rect(position)
    }

    fn range_rects(
        &self,
        layout: &TextLayout,
        range: std::ops::Range<u32>,
        out: &mut Vec<Bounds<Points>>,
    ) {
        if let Some(l) = layout.downcast::<LinuxLayout>() {
            l.range_rects(range, out);
        }
    }

    fn register_font(&self, data: &[u8]) -> Result<(), String> {
        let font = parse_font(data)?;
        let has_family = family_names(&font).next().is_some();
        if !has_family {
            return Err("the font has no family name".to_owned());
        }
        let path = font_file(data).map_err(|e| format!("cannot store font: {e}"))?;
        let mut files = FONT_FILES.lock().unwrap_or_else(|e| e.into_inner());
        if !files.contains(&path) {
            files.push(path.clone());
        }
        let snapshot = files.clone();
        drop(files);
        set_font_files(&self.font_map, &snapshot).map_err(|e| format!("font rejected: {e}"))?;
        // Fonts resolve differently now (a family may have been missing).
        self.ltr.changed();
        self.rtl.changed();
        self.fonts.borrow_mut().clear();
        Ok(())
    }
}

/// The engine thread's font map: PangoFT2, not pangocairo. Cairo's FreeType
/// backend evicts faces across threads unsafely once more than ten font
/// files are open (cairo#436), and the main thread draws with cairo-ft, so
/// the engine must measure without cairo. PangoFT2 shapes and measures
/// through HarfBuzz alone and gives the same logical extents as pangocairo
/// at 96 dpi (its own default is 72). It is a `PangoFcFontMap`, so
/// [`set_font_files`] still applies (#2504).
fn measure_font_map() -> pango::FontMap {
    use glib::translate::FromGlibPtrFull;
    let map = unsafe { fontconfig::pango_ft2_font_map_new() };
    unsafe { fontconfig::pango_ft2_font_map_set_resolution(map, 96.0, 96.0) };
    unsafe { pango::FontMap::from_glib_full(map.cast::<pango::ffi::PangoFontMap>()) }
}

mod fontconfig {
    //! Fontconfig and PangoFc functions the bindings lack: an app font for
    //! a Fontconfig font map without `pango_font_map_add_font_file`, which
    //! only Pango 1.56 has (Ubuntu 24.04 ships 1.52).

    use std::ffi::{c_char, c_int, c_void};

    #[link(name = "fontconfig")]
    unsafe extern "C" {
        pub(super) fn FcInitLoadConfigAndFonts() -> *mut c_void;
        pub(super) fn FcConfigDestroy(config: *mut c_void);
        pub(super) fn FcConfigReference(config: *mut c_void) -> *mut c_void;
        pub(super) fn FcConfigAppFontAddFile(config: *mut c_void, file: *const c_char) -> c_int;
        pub(super) fn FcConfigCreate() -> *mut c_void;
        pub(super) fn FcConfigParseAndLoadFromMemory(
            config: *mut c_void,
            buffer: *const u8,
            complain: c_int,
        ) -> c_int;
        pub(super) fn FcPatternGetString(
            pattern: *mut c_void,
            object: *const c_char,
            n: c_int,
            value: *mut *const u8,
        ) -> c_int;
    }

    #[link(name = "pangoft2-1.0")]
    unsafe extern "C" {
        pub(super) fn pango_fc_font_map_get_type() -> usize;
        pub(super) fn pango_fc_font_get_type() -> usize;
        pub(super) fn pango_fc_font_get_pattern(font: *mut c_void) -> *mut c_void;
        #[cfg(test)]
        pub(super) fn pango_fc_font_map_get_config(map: *mut c_void) -> *mut c_void;
        pub(super) fn pango_fc_font_map_set_config(map: *mut c_void, config: *mut c_void);
        pub(super) fn pango_ft2_font_map_new() -> *mut c_void;
        pub(super) fn pango_ft2_font_map_set_resolution(map: *mut c_void, dpi_x: f64, dpi_y: f64);
    }
}

/// Give this map the configuration of the system fonts and `files`, shared
/// by every map given the same files ([`app_font_config`]).
fn set_font_files(map: &pango::FontMap, files: &[PathBuf]) -> Result<(), String> {
    let ptr: *mut pango::ffi::PangoFontMap = map.to_glib_none().0;
    // SAFETY: a GType query with no arguments.
    let fc_type = unsafe { fontconfig::pango_fc_font_map_get_type() };
    // SAFETY: `ptr` is a live GObject instance (the borrowed `map`).
    let is_fc = unsafe {
        gtk::glib::gobject_ffi::g_type_check_instance_is_a(ptr.cast(), fc_type as _) != 0
    };
    if !is_fc {
        return Err("the font map does not use Fontconfig".to_owned());
    }
    let config = app_font_config(files)?;
    // SAFETY: `ptr` is a PangoFcFontMap. set_config takes its own reference
    // and invalidates the map's caches; ours is released on return.
    unsafe { fontconfig::pango_fc_font_map_set_config(ptr.cast(), config.0) };
    Ok(())
}

/// An owned reference to an `FcConfig`.
struct FontConfig(*mut c_void);

// SAFETY: Fontconfig counts a config's references atomically, and a config
// in [`APP_FONT_CONFIG`] is never changed, so any thread may hold or read it.
unsafe impl Send for FontConfig {}

impl Clone for FontConfig {
    fn clone(&self) -> Self {
        // SAFETY: `self.0` is a live config we hold a reference to.
        FontConfig(unsafe { fontconfig::FcConfigReference(self.0) })
    }
}

impl Drop for FontConfig {
    fn drop(&mut self) {
        // SAFETY: releases our reference to a non-null FcConfig.
        unsafe { fontconfig::FcConfigDestroy(self.0) };
    }
}

/// The configuration built last by [`app_font_config`], and the files it
/// holds besides the system fonts.
static APP_FONT_CONFIG: Mutex<Option<(Vec<PathBuf>, FontConfig)>> = Mutex::new(None);

/// A configuration of the system fonts and `files`, built once per list of
/// files and shared by every font map given that list: the engines' maps
/// and the main thread's. Building one loads the system's whole Fontconfig
/// setup and scans each app font file, which has no cache (hundreds of
/// milliseconds for a few variable fonts), so each new engine reuses it.
/// Neither Fontconfig's current config nor a config a map already uses is
/// ever changed, as other engines and Pango's workers read them
/// concurrently; a new font gets a new config.
fn app_font_config(files: &[PathBuf]) -> Result<FontConfig, String> {
    use std::os::unix::ffi::OsStrExt;

    if let Some((built, config)) = &*APP_FONT_CONFIG.lock().unwrap_or_else(|e| e.into_inner())
        && built == files
    {
        return Ok(config.clone());
    }
    // Built without the lock: the main thread never waits for an engine's
    // build. Two threads asking at once may both build; one config is kept.
    // SAFETY: creates an owned config without changing the process's current one.
    let config = unsafe { fontconfig::FcInitLoadConfigAndFonts() };
    if config.is_null() {
        return Err("Fontconfig could not load the system configuration".to_owned());
    }
    let config = FontConfig(config);
    for file in files {
        let path = std::ffi::CString::new(file.as_os_str().as_bytes())
            .map_err(|_| "the font's path has a NUL byte".to_owned())?;
        // SAFETY: the config is ours alone until it is shared below, and
        // the nul-terminated path outlives this synchronous call.
        if unsafe { fontconfig::FcConfigAppFontAddFile(config.0, path.as_ptr()) } == 0 {
            return Err(format!("Fontconfig could not read {}", file.display()));
        }
    }
    let mut shared = APP_FONT_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    match &*shared {
        Some((built, kept)) if built == files => return Ok(kept.clone()),
        // Registered fonts are only added: a longer list is newer.
        Some((built, _)) if built.len() > files.len() => {}
        _ => *shared = Some((files.to_vec(), config.clone())),
    }
    Ok(config)
}

/// The file Fontconfig loaded `font` from, if it is a Fontconfig font.
fn font_file_of(font: &pango::Font) -> Option<String> {
    let ptr: *mut pango::ffi::PangoFont = font.to_glib_none().0;
    // SAFETY: a GType query, then an instance check on the live `font`.
    let is_fc = unsafe {
        let fc_type = fontconfig::pango_fc_font_get_type();
        gtk::glib::gobject_ffi::g_type_check_instance_is_a(ptr.cast(), fc_type as _) != 0
    };
    if !is_fc {
        return None;
    }
    // SAFETY: `ptr` is a PangoFcFont; the pattern is owned by it and the
    // string by the pattern, both alive while `font` is.
    unsafe {
        let pattern = fontconfig::pango_fc_font_get_pattern(ptr.cast());
        let mut file = std::ptr::null();
        if pattern.is_null()
            || fontconfig::FcPatternGetString(pattern, c"file".as_ptr(), 0, &mut file) != 0
            || file.is_null()
        {
            return None;
        }
        let file = std::ffi::CStr::from_ptr(file.cast()).to_str().ok()?;
        (!file.contains('\n')).then(|| file.to_owned())
    }
}

/// Fontconfig's `10-scale-bitmap-fonts.conf`, which every system config
/// includes: a bitmap face (color emoji) is scaled from its strike to the
/// size asked for. Without it, cairo draws the strike as is (Noto Color
/// Emoji's is 109px), far bigger than the space the text was laid out in.
const SCALE_BITMAP_FONTS: &std::ffi::CStr = cr#"<?xml version="1.0"?><fontconfig>
<match target="font"><test name="outline" compare="eq"><bool>false</bool></test>
<edit name="pixelsizefixupfactor" mode="assign"><divide>
<name target="pattern">pixelsize</name><name target="font">pixelsize</name>
</divide></edit></match>
<match target="font"><test name="outline" compare="eq"><bool>false</bool></test>
<test name="pixelsizefixupfactor" compare="not_eq"><double>1.0</double></test>
<edit name="matrix" mode="assign"><times><name>matrix</name><matrix>
<name>pixelsizefixupfactor</name><double>0</double>
<double>0</double><name>pixelsizefixupfactor</name>
</matrix></times></edit>
<edit name="size" mode="assign"><divide><name>size</name><name>pixelsizefixupfactor</name></divide></edit>
</match></fontconfig>"#;

/// A font map whose Fontconfig configuration holds only `file`, without
/// the user's rules: a description resolves to a face of that file, never
/// to another font a `<match>` rule prefers (#3583). Bitmap faces are still
/// scaled to the size asked for ([`SCALE_BITMAP_FONTS`]).
fn single_file_font_map(file: &str) -> Option<pango::FontMap> {
    struct Config(*mut c_void);
    impl Drop for Config {
        fn drop(&mut self) {
            // SAFETY: our owned reference to a non-null FcConfig.
            unsafe { fontconfig::FcConfigDestroy(self.0) };
        }
    }
    let path = std::ffi::CString::new(file).ok()?;
    // SAFETY: an owned, empty config, not the process's current one.
    let config = unsafe { fontconfig::FcConfigCreate() };
    if config.is_null() {
        return None;
    }
    let config = Config(config);
    // SAFETY: the config is ours alone; the rules are a NUL-terminated
    // string that outlives the call.
    if unsafe {
        fontconfig::FcConfigParseAndLoadFromMemory(config.0, SCALE_BITMAP_FONTS.as_ptr().cast(), 1)
    } == 0
    {
        log::warn!("cannot load the bitmap font scaling rules");
    }
    // SAFETY: the config is ours alone; the path outlives the call.
    if unsafe { fontconfig::FcConfigAppFontAddFile(config.0, path.as_ptr()) } == 0 {
        return None;
    }
    let map: pango::FontMap = pangocairo::FontMap::new().upcast();
    let ptr: *mut pango::ffi::PangoFontMap = map.to_glib_none().0;
    // SAFETY: as in set_font_files; pangocairo's map on Linux is a
    // PangoFcFontMap (checked), which takes its own reference.
    unsafe {
        let fc_type = fontconfig::pango_fc_font_map_get_type();
        if gtk::glib::gobject_ffi::g_type_check_instance_is_a(ptr.cast(), fc_type as _) == 0 {
            return None;
        }
        fontconfig::pango_fc_font_map_set_config(ptr.cast(), config.0);
    }
    Some(map)
}

/// Writes font data to `<user cache>/nsh/fonts/<hash>.ttf` (once).
fn font_file(data: &[u8]) -> std::io::Result<PathBuf> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    data.hash(&mut hasher);
    let dir = gtk::glib::user_cache_dir().join("nsh").join("fonts");
    let path = dir.join(format!("{:016x}.ttf", hasher.finish()));
    if !path.exists() {
        std::fs::create_dir_all(&dir)?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(path)
}

/// Fonts of the main thread, loaded from GTK's font map.
struct MainFonts {
    context: pango::Context,
    /// Unhinted context on the same font map for drawing OpenType CFF fonts
    /// under automatic unhinted metrics ([`should_unhint_cff_draw`]).
    unhinted_context: Option<pango::Context>,
    fonts: FxHashMap<Arc<str>, Option<pango::Font>>,
    /// A context per font file, see [`single_file_font_map`].
    files_contexts: FxHashMap<Box<str>, Option<pango::Context>>,
    /// Cached CFF header checks keyed by font file path.
    cff_files: FxHashMap<Box<str>, bool>,
    /// How many of [`FONT_FILES`] were added to the font map.
    files: usize,
}

impl MainFonts {
    fn is_cff(&mut self, path: &str) -> bool {
        if let Some(&cached) = self.cff_files.get(path) {
            return cached;
        }
        let cff = is_cff_font_file(path);
        if self.cff_files.len() >= 256 {
            self.cff_files.clear();
        }
        self.cff_files.insert(path.into(), cff);
        cff
    }
}

thread_local! {
    static MAIN_FONTS: RefCell<Option<MainFonts>> = const { RefCell::new(None) };
}

/// Whether [`main_font`] needs a dedicated [`single_file_font_map`] for
/// `expected_file`: only when the engine recorded a specific Fontconfig file
/// and the default `pangocairo` font map resolved to a different file (or no
/// Fontconfig file), e.g. because of a user `<match>` rule (#3583).
fn should_use_single_file_map(expected_file: &str, resolved_file: Option<&str>) -> bool {
    !expected_file.is_empty() && resolved_file != Some(expected_file)
}

/// The main thread's font for a description the engine laid text out with.
fn main_font(desc: &Arc<str>) -> Option<pango::Font> {
    MAIN_FONTS.with_borrow_mut(|fonts| {
        let fonts = fonts.get_or_insert_with(|| {
            let rendering = font_rendering();
            let map = pangocairo::FontMap::default();
            let unhinted_context = should_unhint_cff_draw(rendering).then(|| {
                context(
                    &map,
                    FontRendering {
                        hint_style: pangocairo::cairo::HintStyle::None,
                        ..rendering
                    },
                    true,
                )
            });
            MainFonts {
                context: context(&map, rendering, true),
                unhinted_context,
                fonts: FxHashMap::default(),
                files_contexts: FxHashMap::default(),
                cff_files: FxHashMap::default(),
                files: 0,
            }
        });
        if let Some(font) = fonts.fonts.get(desc) {
            return font.clone();
        }
        let files = FONT_FILES.lock().unwrap_or_else(|e| e.into_inner());
        if files.len() > fonts.files
            && let Some(map) = fonts.context.font_map()
        {
            if let Err(err) = set_font_files(&map, &files) {
                log::warn!("cannot load app fonts: {err}");
            }
            fonts.files = files.len();
            fonts.context.changed();
            if let Some(unhinted) = &fonts.unhinted_context {
                unhinted.changed();
            }
        }
        drop(files);
        let (description, file) = desc.split_once('\n').unwrap_or((desc, ""));
        let description = pango::FontDescription::from_string(description);
        let default_font = fonts
            .context
            .font_map()
            .and_then(|map| map.load_font(&fonts.context, &description));
        let resolved_file = default_font.as_ref().and_then(font_file_of);
        let use_single_file = should_use_single_file_map(file, resolved_file.as_deref());
        let effective_file = if use_single_file {
            file
        } else {
            resolved_file.as_deref().unwrap_or("")
        };
        let use_unhinted = fonts.unhinted_context.is_some()
            && !effective_file.is_empty()
            && fonts.is_cff(effective_file);
        let font = if use_single_file {
            if fonts.files_contexts.len() >= 64 {
                fonts.files_contexts.clear();
            }
            let rendering = font_rendering();
            let effective_rendering = if use_unhinted {
                FontRendering {
                    hint_style: pangocairo::cairo::HintStyle::None,
                    ..rendering
                }
            } else {
                rendering
            };
            let file_context = fonts.files_contexts.entry(file.into()).or_insert_with(|| {
                single_file_font_map(file).map(|map| context(&map, effective_rendering, true))
            });
            file_context
                .as_ref()
                .and_then(|c| c.font_map()?.load_font(c, &description))
                .or(default_font)
        } else if use_unhinted {
            fonts
                .unhinted_context
                .as_ref()
                .and_then(|c| c.font_map()?.load_font(c, &description))
                .filter(|f| font_file_of(f).as_deref() == Some(effective_file))
                .or(default_font)
        } else {
            default_font
        };
        if font.is_none() {
            log::warn!("cannot load font {desc}");
        }
        if fonts.fonts.len() >= 256 {
            fonts.fonts.clear();
        }
        fonts.fonts.insert(desc.clone(), font.clone());
        font
    })
}

/// The text a view draws.
pub(crate) struct DrawnText {
    /// The content.
    pub(crate) text: Arc<AttributedText>,
    /// Where the layout goes in the view.
    pub(crate) content: Bounds<Points>,
    /// The engine's layout of it.
    pub(crate) layout: TextLayout,
    /// The render node, built on first draw.
    node: OnceCell<Option<gsk::RenderNode>>,
    /// The glyphs in opaque colors, the mask of `backgroundClip: "text"`,
    /// built on first draw.
    mask: OnceCell<Option<gsk::RenderNode>>,
    /// Selection geometry reused across redraws, including selectable views.
    selection_rects: RefCell<Vec<Bounds<Points>>>,
    /// The selection of selectable text, kept across new content.
    selection: Option<Rc<Selection>>,
}

/// A text view's new content.
pub(crate) fn set(
    view: &NshView,
    text: &Arc<AttributedText>,
    layout: &TextLayout,
    content: Bounds<Points>,
) {
    let old = view.state_mut().text.take();
    let was = old.as_ref().is_some_and(|o| o.text.is_selectable());
    let mut selection = None;
    match old.and_then(|o| o.selection.map(|s| (s, o.text))) {
        Some((s, old)) if text.is_selectable() => {
            // Offsets into other text mean nothing: the selection ends
            // as `select(.., None)` ends one, or the view would keep the
            // focus, Ctrl+A / Ctrl+C and the watcher for a selection that
            // is no more (`select` cannot clear a range already `None`).
            if old.text != text.text && s.range.take().is_some() {
                s.watch_outside(view, false);
                s.release(view);
            }
            selection = Some(s);
        }
        Some((s, _)) => s.uninstall(view),
        None if text.is_selectable() => selection = Some(Selection::install(view)),
        None => {}
    }
    view.state_mut().text = Some(DrawnText {
        text: text.clone(),
        content,
        layout: layout.clone(),
        node: OnceCell::new(),
        mask: OnceCell::new(),
        selection_rects: RefCell::new(Vec::new()),
        selection,
    });
    if was != text.is_selectable() {
        // The I-beam.
        crate::input::style_changed(view);
    }
    view.changed();
}

/// The view draws selectable text: mouse drags over it select rather
/// than scroll, and its pointer is the I-beam.
pub(crate) fn selectable(state: &ViewState) -> bool {
    state.text.as_ref().is_some_and(|t| t.text.is_selectable())
}

/// How far above and below its frame a text's glyphs and underlines may
/// reach (points): glyphs under a `lineHeight` shorter than their font, in a
/// taller fallback font, or in a frame that rounding made a pixel shorter
/// than the text. Its view widens the clip and damage of its content by
/// this much, as a browser draws text outside the box (`overflow: hidden`
/// still cuts it).
pub(crate) fn vertical_overflow(state: &ViewState) -> (f32, f32) {
    let Some(drawn) = &state.text else {
        return (0.0, 0.0);
    };
    let Some(layout) = drawn.layout.downcast::<LinuxLayout>() else {
        return (0.0, 0.0);
    };
    layout_vertical_overflow(
        &drawn.text,
        layout,
        drawn.content.origin.y.0,
        state.frame.size.height.0,
    )
}

/// [`vertical_overflow`] of `layout`, `top` below the top of a frame
/// `height` tall.
fn layout_vertical_overflow(
    text: &AttributedText,
    layout: &LinuxLayout,
    top: f32,
    height: f32,
) -> (f32, f32) {
    let (mut above, mut below) = (0.0f32, 0.0f32);
    for line in &layout.lines {
        // Only of lines whose box or baseline is in the frame: a box too
        // short for its text still cuts the lines past it. The box counts too
        // because a `lineHeight` well under the font's puts the baseline at
        // its bottom, which rounding to pixels leaves outside the frame: up
        // to a point, so a box may pass the frame by as much.
        let (y, baseline) = (top + line.info.y.0, top + line.baseline);
        let boxed = y >= -1.0 && y + line.info.height.0 <= height + 1.0;
        if !boxed && !(0.0..=height).contains(&baseline) {
            continue;
        }
        for run in &layout.runs[line.runs.clone()] {
            above = above.max(run.font.extents.0 - baseline);
            below = below.max(baseline + run.font.extents.1 - height);
        }
    }
    let underlined = || text.spans.iter().filter(|s| s.style.decoration.underline);
    if underlined().next().is_some() {
        // The font's line: its bottom below the baseline, a point more for
        // the thickness rounded to pixels. Counted from the baseline, more
        // than it can pass the frame by.
        let font = layout
            .runs
            .iter()
            .map(|run| run.font.underline.1 - run.font.underline.0 + 1.0)
            .fold(0.0, f32::max);
        // An explicit `underlineOffset` or `decorationThickness` may reach
        // further.
        let underline = underlined().fold(font, |most, s| {
            let thickness = s.style.decoration_thickness.map_or(font, |t| t.0 + 1.0);
            let offset = s.style.underline_offset.map_or(font, |o| o.0);
            most.max(offset.max(0.0) + thickness)
        });
        below = below.max(underline);
    }
    (above.ceil(), below.ceil())
}

/// Paints the view's background (`paint`) inside its text's glyphs only,
/// as CSS `background-clip: text` does.
pub(crate) fn draw_clipped_background(
    snapshot: &gtk::Snapshot,
    state: &ViewState,
    paint: impl FnOnce(&gtk::Snapshot),
) {
    let Some(drawn) = &state.text else { return };
    let mask = drawn.mask.get_or_init(|| {
        let layout = drawn.layout.downcast::<LinuxLayout>()?;
        // The glyphs' coverage, whatever their color: the usual
        // `color: transparent` would leave nothing of them.
        let mut text = (*drawn.text).clone();
        text.shadow = None;
        for span in &mut text.spans {
            span.style.color = nsh_core::Color(0x000000ff);
        }
        build(&text, layout, drawn.content)
    });
    if let Some(mask) = mask {
        // The mask first, then what it masks.
        snapshot.push_mask(gsk::MaskMode::Alpha);
        snapshot.append_node(mask);
        snapshot.pop();
        paint(snapshot);
        snapshot.pop();
    }
}

pub(crate) fn draw(snapshot: &gtk::Snapshot, state: &ViewState) {
    let Some(drawn) = &state.text else { return };
    if drawn.text.has_backgrounds()
        && let Some(layout) = drawn.layout.downcast::<LinuxLayout>()
    {
        let (cx, cy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
        layout.background_rects(&drawn.text, |x, y, w, h, r, color| {
            let rect = graphene::Rect::new(cx + x, cy + y, w, h);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, r));
            snapshot.append_color(&crate::decor::rgba(color), &rect);
            snapshot.pop();
        });
    }
    // A selectable text's own selection, or its part of its area's.
    let range = drawn
        .selection
        .as_ref()
        .and_then(|s| s.range.get())
        .or(state.area_selection);
    if let Some(range) = range
        && let Some(layout) = drawn.layout.downcast::<LinuxLayout>()
    {
        let color = crate::decor::rgba(selection_tint(&drawn.text));
        let (cx, cy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
        let mut rects = drawn.selection_rects.borrow_mut();
        rects.clear();
        // Hidden characters show no highlight, as nothing of them shows.
        for shown in drawn.text.visible_ranges(range.0..range.1) {
            layout.range_rects(shown, &mut rects);
        }
        for r in rects.iter() {
            let (x, y) = (cx + r.origin.x.0, cy + r.origin.y.0);
            snapshot.append_color(
                &color,
                &graphene::Rect::new(x, y, r.size.width.0, r.size.height.0),
            );
        }
    }
    let node = drawn.node.get_or_init(|| {
        let layout = drawn.layout.downcast::<LinuxLayout>()?;
        build(&drawn.text, layout, drawn.content)
    });
    let Some(node) = node else { return };
    // An animated color (`AnimationProp::Color`) or a transition of the
    // text's color recolors the cached glyphs, keeping their coverage,
    // rather than building them again on every frame.
    match state
        .anim
        .color
        .or_else(|| state.live.as_ref()?.text_color())
    {
        Some(c) => {
            let c = crate::decor::rgba(c);
            snapshot.push_color_matrix(
                &graphene::Matrix::from_float([
                    0.0,
                    0.0,
                    0.0,
                    0.0, //
                    0.0,
                    0.0,
                    0.0,
                    0.0, //
                    0.0,
                    0.0,
                    0.0,
                    0.0, //
                    0.0,
                    0.0,
                    0.0,
                    c.alpha(),
                ]),
                &graphene::Vec4::new(c.red(), c.green(), c.blue(), 0.0),
            );
            snapshot.append_node(node);
            snapshot.pop();
        }
        None => snapshot.append_node(node),
    }
}

/// The render node of a laid out text: glyph runs split where the color
/// or decoration changes, decorations, the shadow.
fn build(
    text: &AttributedText,
    layout: &LinuxLayout,
    content: Bounds<Points>,
) -> Option<gsk::RenderNode> {
    if layout.runs.is_empty() {
        return None;
    }
    let snapshot = gtk::Snapshot::new();
    if let Some(shadow) = text.shadow {
        snapshot.push_shadow(&[gsk::Shadow::new(
            crate::decor::rgba(shadow.color),
            shadow.offset_x.0,
            shadow.offset_y.0,
            shadow.radius.0,
        )]);
    }
    let default = ResolvedTextStyle::default();
    let px = device_pixel();
    // One underline per line: a line set in several fonts (a CJK fallback
    // beside Latin) draws it at its lowest top and thickest, as one
    // continuous line rather than steps at each font change.
    let mut underlines = vec![(0.0f32, 0.0f32); layout.runs.len()];
    for line in &layout.lines {
        let runs = &layout.runs[line.runs.clone()];
        let top = runs
            .iter()
            .map(|r| r.font.underline.0)
            .fold(f32::INFINITY, f32::min);
        let thickness = runs.iter().map(|r| r.font.underline.1).fold(0.0, f32::max);
        underlines[line.runs.clone()].fill((top, thickness));
    }
    let mut pieces = Vec::new();
    for (index, run) in layout.runs.iter().enumerate() {
        let Some(font) = main_font(&run.font.desc) else {
            continue;
        };
        let underline = match underlines[index] {
            (top, _) if top.is_finite() => underlines[index],
            _ => run.font.underline,
        };
        let baseline = content.origin.y.0 + run.baseline;
        let mut x = content.origin.x.0 + run.x;
        let mut i = 0;
        while i < run.glyphs.len() {
            let span = span_at(&text.spans, run.glyphs[i].index);
            let mut j = i + 1;
            while j < run.glyphs.len() && span_at(&text.spans, run.glyphs[j].index) == span {
                j += 1;
            }
            let glyphs = &run.glyphs[i..j];
            let style = text.spans.get(span).map_or(&default, |s| &s.style);
            if style.hidden {
                // Nothing of a hidden run is drawn: not its color emoji,
                // which keep their own colors, nor its shadow.
                x += from_pango(glyphs.iter().map(|g| g.width).sum::<i32>());
                i = j;
                continue;
            }
            // GSK drops empty glyphs (tabs), their advance too: it goes to the
            // glyph before them.
            let drawn = glyphs.iter().filter(|g| g.id != GLYPH_EMPTY).count();
            let mut string = pango::GlyphString::new();
            string.set_size(drawn as i32);
            let mut width = 0;
            // Glyphs start on whole device pixels (rounding the pen, so the
            // run keeps its laid out width): GSK rasterizes a glyph once
            // per sub-pixel phase it is drawn at, and up to four phases made
            // the first frame's glyph work several times what it needs.
            let origin = (x / px).round() * px;
            let mut pen = x - origin;
            // Where the glyph being placed starts, and the first one drawn.
            let (mut start, mut first) = (0.0f32, 0.0f32);
            let mut infos = string.glyph_info_mut().iter_mut();
            let mut glyphs_left = glyphs.iter().peekable();
            while let Some(g) = glyphs_left.next() {
                width += g.width;
                pen += from_pango(g.width);
                if g.id == GLYPH_EMPTY {
                    // Before the first glyph: that one starts after it.
                    start = (pen / px).round() * px;
                    first = start;
                    continue;
                }
                while let Some(empty) = glyphs_left.next_if(|g| g.id == GLYPH_EMPTY) {
                    width += empty.width;
                    pen += from_pango(empty.width);
                }
                let Some(info) = infos.next() else { break };
                info.set_glyph(g.id);
                let geometry = info.geometry_mut();
                let next = (pen / px).round() * px;
                geometry.set_width(pango::units_from_double(f64::from(next - start)));
                start = next;
                geometry.set_x_offset(g.x_offset);
                geometry.set_y_offset(g.y_offset);
                // SAFETY: `as_ptr` points at the `PangoGlyphInfo` this
                // exclusively borrowed `GlyphInfo` wraps.
                unsafe { (*info.as_ptr()).attr.is_cluster_start = g.attr };
            }
            let width = from_pango(width);
            if drawn > 0
                && let Some(node) = gsk::TextNode::new(
                    &font,
                    &string,
                    &crate::decor::rgba(style.color),
                    &graphene::Point::new(origin + first, baseline),
                )
            {
                snapshot.append_node(node);
            }
            if !style.decoration.is_none() {
                pieces.push(DecorationPiece {
                    span,
                    style,
                    font: &run.font,
                    underline,
                    x,
                    width,
                    baseline,
                    ink: Some(UnderInk {
                        font: font.clone(),
                        size: run.font.size,
                        glyphs,
                        x,
                    }),
                });
            }
            x += width;
            i = j;
        }
    }
    // The pieces of one span side by side (its text in several fonts) make
    // one line, whose dashes run on across them.
    nsh_core::decoration_strokes(
        &pieces,
        |p| ((p.span, p.baseline), Points(p.x), Points(p.x + p.width)),
        |run, left, right| {
            for piece in run {
                decorate(&snapshot, piece, (left.0, (right - left).0));
            }
        },
    );
    if text.shadow.is_some() {
        snapshot.pop();
    }
    snapshot.to_node()
}

/// One device pixel in points on the monitor with the fewest pixels per
/// point: decorations at least this thick (and this far apart) stay
/// legible wherever the text shows. Text nodes are built once and shared
/// by every scale, so this cannot be the window's own.
fn device_pixel() -> f32 {
    let Some(display) = gtk::gdk::Display::default() else {
        return 1.0;
    };
    let monitors = display.monitors();
    let scale = (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .map(|m| m.scale())
        .filter(|s| *s > 0.0)
        .fold(f64::INFINITY, f64::min);
    if scale.is_finite() {
        (1.0 / scale) as f32
    } else {
        1.0
    }
}

/// A run's stretch of one span, whose decoration lines `build` draws once it
/// has them all.
struct DecorationPiece<'a> {
    span: usize,
    style: &'a ResolvedTextStyle,
    font: &'a FontInfo,
    /// The top of the line's underline above the baseline, and its
    /// thickness.
    underline: (f32, f32),
    x: f32,
    width: f32,
    baseline: f32,
    /// The glyphs drawn over its underline, which a solid one skips.
    ink: Option<UnderInk<'a>>,
}

/// Glyphs an underline runs under: a stretch of a run in `font` (the main
/// thread's, as drawn), left to right from `x`.
struct UnderInk<'a> {
    font: pango::Font,
    /// Em size (points), for the clearance.
    size: f32,
    glyphs: &'a [Glyph],
    x: f32,
}

/// Font, glyph, band top and bottom (bits).
type InkKey = (pango::Font, u32, u32, u32);

thread_local! {
    /// Where each glyph's ink crosses an underline band, from its origin:
    /// outlines are only taken once per glyph, not every frame. Bounded:
    /// animated font sizes make new fonts every frame.
    static INK: RefCell<FxHashMap<InkKey, Option<(f32, f32)>>> =
        RefCell::new(FxHashMap::default());
    /// A context to take glyph outlines on (never drawn).
    static OUTLINES: Option<pangocairo::cairo::Context> =
        pangocairo::cairo::ImageSurface::create(pangocairo::cairo::Format::A8, 1, 1)
            .ok()
            .and_then(|surface| pangocairo::cairo::Context::new(&surface).ok());
}

impl UnderInk<'_> {
    /// Where the glyphs' ink crosses a line `top` below the baseline and
    /// `thickness` thick, widened by the clearance (`nsh_core::SkipInk`):
    /// the gaps to leave in it, in no order.
    fn gaps(&self, top: f32, thickness: f32) -> Vec<(f32, f32)> {
        let band = nsh_core::SkipInk::band(top, thickness, self.size);
        let mut gaps = Vec::new();
        let mut pen = self.x;
        for g in self.glyphs {
            let origin = pen + from_pango(g.x_offset);
            pen += from_pango(g.width);
            if g.id & GLYPH_UNKNOWN_FLAG != 0 || g.id == GLYPH_EMPTY {
                // Hex boxes and invisible characters: no descenders.
                continue;
            }
            // CJK glyphs are drawn over (`SkipInk::draws_over`).
            if nsh_core::SkipInk::draws_over(from_pango(g.width), self.size) {
                continue;
            }
            let key = (
                self.font.clone(),
                g.id,
                band.top.to_bits(),
                band.bottom.to_bits(),
            );
            let span = INK.with_borrow_mut(|cache| {
                if let Some(&span) = cache.get(&key) {
                    return span;
                }
                if cache.len() >= 4096 {
                    cache.clear();
                }
                let span = glyph_band(&self.font, g.id, &band);
                cache.insert(key, span);
                span
            });
            band.push(&mut gaps, span.map(|(l, r)| (origin + l, origin + r)));
        }
        gaps
    }
}

/// The left and right edges (from its origin) of where `glyph`'s outline
/// in `font` crosses `band`: cairo's outline, flattened to lines, each
/// line's stretch inside the band (`SkipInk::segment`). A bitmap glyph
/// (color emoji) has no outline and crosses nothing; a glyph's vertical
/// offset (rare: marks) is not followed.
fn glyph_band(font: &pango::Font, glyph: u32, band: &nsh_core::SkipInk) -> Option<(f32, f32)> {
    use pangocairo::{cairo::PathSegment, prelude::PangoCairoFontExt};
    let scaled = font.dynamic_cast_ref::<pangocairo::Font>()?.scaled_font()?;
    OUTLINES.with(|cr| {
        let cr = cr.as_ref()?;
        cr.new_path();
        cr.set_scaled_font(&scaled);
        cr.glyph_path(&[pangocairo::cairo::Glyph::new(glyph.into(), 0.0, 0.0)]);
        let path = cr.copy_path_flat().ok()?;
        cr.new_path();
        let mut span: Option<(f32, f32)> = None;
        let (mut start, mut at) = ((0.0, 0.0), (0.0, 0.0));
        for segment in path.iter() {
            let to = match segment {
                PathSegment::MoveTo((x, y)) => {
                    start = (x as f32, y as f32);
                    at = start;
                    continue;
                }
                PathSegment::LineTo((x, y)) => (x as f32, y as f32),
                PathSegment::ClosePath => start,
                // Flattened paths have no curves.
                PathSegment::CurveTo(..) => continue,
            };
            if let Some((l, r)) = band.segment(at.0, at.1, to.0, to.1) {
                span = Some(span.map_or((l, r), |(a, b)| (a.min(l), b.max(r))));
            }
            at = to;
        }
        span
    })
}

/// Draws the underline / strikethrough of `piece`, part of a line `extent`
/// (left edge and width) its dashes are laid out over.
///
/// Thicknesses, gaps and offsets are whole device pixels (at least one):
/// a font's sub-pixel underline would otherwise blur the two lines of
/// `double` into one, and dots and waves into a smudge.
///
/// A solid underline sits where the browser puts it and breaks where the
/// ink of the glyphs drawn over it crosses it, as CoreText and browsers
/// draw one (`text-decoration-skip-ink: auto`): the descenders of
/// `g j p q y` stand in a gap instead of running through the line.
fn decorate(snapshot: &gtk::Snapshot, piece: &DecorationPiece<'_>, extent: (f32, f32)) {
    let &DecorationPiece {
        style,
        font,
        underline,
        x,
        width,
        baseline,
        ..
    } = piece;
    let d = style.decoration;
    if !d.underline && !d.line_through || width <= 0.0 {
        return;
    }
    let px = device_pixel();
    let pixels = |v: f32| (v / px).round().max(1.0) * px;
    let color = crate::decor::rgba(style.decoration_color.unwrap_or(style.color));
    let line = |top: f32, thickness: f32, ink: Option<&UnderInk<'_>>| {
        let thickness = pixels(style.decoration_thickness.map_or(thickness, |t| t.0));
        // The line's top below the baseline before rounding: the same on
        // every line, so each glyph's ink is measured once.
        let below = top - baseline;
        let top = (top / px).round() * px;
        let mid = top + thickness / 2.0;
        match style.decoration_style {
            DecorationStyle::Solid => {
                let mut gaps = ink
                    .map(|ink| ink.gaps(below, thickness))
                    .unwrap_or_default();
                for (l, r) in nsh_core::SkipInk::pieces(x, x + width, &mut gaps) {
                    snapshot.append_color(&color, &graphene::Rect::new(l, top, r - l, thickness));
                }
            }
            DecorationStyle::Double => {
                // Two lines of the thickness, as far apart (as CSS),
                // centered where the single line goes: below it, the
                // second line of small text would fall out of its box.
                for y in [top - thickness, top + thickness] {
                    snapshot.append_color(&color, &graphene::Rect::new(x, y, width, thickness));
                }
            }
            DecorationStyle::Dashed => {
                // Whole dashes at both ends of the whole line; this piece
                // draws its part of them, their edges on whole device
                // pixels.
                let (left, length) = extent;
                let edge = |v: f32| (v / px).round() * px;
                let dashes = nsh_core::DecorationDashes::new(Points(length), Points(thickness));
                for (start, end) in dashes.within(Points(x - left), Points(x + width - left)) {
                    let (start, end) = (edge(left + start.0), edge(left + end.0));
                    if end > start {
                        let dash = graphene::Rect::new(start, top, end - start, thickness);
                        snapshot.append_color(&color, &dash);
                    }
                }
            }
            DecorationStyle::Dotted | DecorationStyle::Wavy => {
                let path = gsk::PathBuilder::new();
                path.move_to(x, mid);
                let stroke = gsk::Stroke::new(thickness);
                if style.decoration_style == DecorationStyle::Wavy {
                    let amplitude = pixels((thickness * 1.5).max(2.0 * px));
                    let step = amplitude * 2.0;
                    let mut cx = x;
                    let mut up = true;
                    while cx < x + width {
                        let nx = (cx + step).min(x + width);
                        let peak = if up { mid - amplitude } else { mid + amplitude };
                        path.quad_to((cx + nx) / 2.0, peak, nx, mid);
                        cx = nx;
                        up = !up;
                    }
                } else {
                    path.line_to(x + width, mid);
                    let dash = if thickness >= 3.0 * px {
                        // Round dots, a dot apart.
                        stroke.set_line_cap(gsk::LineCap::Round);
                        [0.0, thickness * 2.0]
                    } else {
                        // Thin dots stay square: round ones would only
                        // be antialiasing.
                        [thickness, thickness]
                    };
                    stroke.set_dash(&dash);
                }
                snapshot.append_stroke(&path.to_path(), &stroke, &color);
            }
        }
    };
    if d.underline {
        let top = match style.underline_offset {
            Some(offset) => baseline + offset.0,
            // A thickness of its own moves the browser's position
            // (`TextDecoration::auto_underline`).
            None => match style.decoration_thickness {
                Some(t) => {
                    baseline + nsh_core::TextDecoration::auto_underline(font.size, Some(t.0)).0
                }
                None => baseline - underline.0,
            },
        };
        line(top, underline.1, piece.ink.as_ref());
    }
    if d.line_through {
        line(baseline - font.strikethrough.0, font.strikethrough.1, None);
    }
}

/// The first rectangle (view coordinates: x, y, width, height) the
/// characters `start..end` of the text view with `state` cover (the test
/// agent's spans).
#[cfg(feature = "dev")]
pub(crate) fn range_rect(state: &ViewState, start: u32, end: u32) -> Option<(f32, f32, f32, f32)> {
    let drawn = state.text.as_ref()?;
    let layout = drawn.layout.downcast::<LinuxLayout>()?;
    let (cx, cy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
    let mut rects = Vec::new();
    layout.range_rects(start..end, &mut rects);
    rects.first().map(|r| {
        (
            cx + r.origin.x.0,
            cy + r.origin.y.0,
            r.size.width.0,
            r.size.height.0,
        )
    })
}

/// The UTF-16 offset of the character at `(x, y)` (view coordinates), for
/// presses on nested text links.
pub(crate) fn char_at(state: &ViewState, x: f32, y: f32) -> Option<u32> {
    let drawn = state.text.as_ref()?;
    let layout = drawn.layout.downcast::<LinuxLayout>()?;
    let (x, y) = (x - drawn.content.origin.x.0, y - drawn.content.origin.y.0);
    let line = layout
        .lines
        .iter()
        .find(|l| y >= l.info.y.0 && y < (l.info.y + l.info.height).0)?;
    for run in &layout.runs[line.runs.clone()] {
        let mut gx = run.x;
        for g in &run.glyphs {
            let w = from_pango(g.width);
            if x >= gx && x < gx + w {
                return Some(g.index);
            }
            gx += w;
        }
    }
    None
}

// --- Selection ----------------------------------------------------------------------

/// How far (points) the mouse moves on selectable text before a drag
/// selects: past input's press slop where the press would fire (a link, an
/// `onPress`), so a click never does both.
pub(crate) const SELECT_SLOP: f32 = 3.0;
/// The same over a press target.
pub(crate) const SELECT_SLOP_PRESS: f32 = 10.0;

/// What a drag extends the selection by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Paragraph,
}

/// The range selection of a selectable text view, desktop style: a mouse
/// drag selects characters, a double click words and a triple click the
/// paragraph (and drags on by them), Shift+click extends, Ctrl+C copies,
/// Ctrl+A selects all, Escape or a press anywhere else clears. Offsets are
/// UTF-16, as the layout's glyph clusters.
///
/// The view takes keyboard focus only while it has a selection (views are
/// not focusable otherwise, so they never take Tab focus).
pub(crate) struct Selection {
    /// The selected range (`start < end`).
    range: Cell<Option<(u32, u32)>>,
    /// The range a drag started from (a caret, the word or paragraph
    /// pressed), which stays selected while it extends.
    anchor: Cell<(u32, u32)>,
    unit: Cell<Unit>,
    /// The pressed button moved far enough to select.
    dragging: Cell<bool>,
    /// The press began over a press target (links, `onPress`).
    over_press: Cell<bool>,
    /// The view's controllers (click, drag, keys).
    controllers: [gtk::EventController; 3],
    /// While there is a selection: the window, with its controller and
    /// handler that clear it on presses and on the focus going elsewhere.
    outside: RefCell<Option<(gtk::Window, gtk::EventController, glib::SignalHandlerId)>>,
}

impl Selection {
    /// Gives `view` its selection controllers.
    fn install(view: &NshView) -> Rc<Selection> {
        let click = gtk::GestureClick::new();
        click.set_button(gtk::gdk::BUTTON_PRIMARY);
        let drag = gtk::GestureDrag::new();
        drag.set_button(gtk::gdk::BUTTON_PRIMARY);
        let keys = gtk::EventControllerKey::new();
        let selection = Rc::new(Selection {
            range: Cell::new(None),
            anchor: Cell::new((0, 0)),
            unit: Cell::new(Unit::Char),
            dragging: Cell::new(false),
            over_press: Cell::new(false),
            controllers: [
                click.clone().upcast(),
                drag.clone().upcast(),
                keys.clone().upcast(),
            ],
            outside: RefCell::new(None),
        });
        let weak = view.downgrade();
        click.connect_pressed(move |g, n, x, y| {
            if let Some(view) = weak.upgrade()
                && !from_touch(g.upcast_ref())
            {
                pressed(&view, n, x as f32, y as f32, g.current_event_state());
            }
        });
        let weak = view.downgrade();
        drag.connect_drag_update(move |g, dx, dy| {
            let (Some(view), Some((x, y))) = (weak.upgrade(), g.start_point()) else {
                return;
            };
            if !from_touch(g.upcast_ref()) {
                dragged(
                    &view,
                    dx as f32,
                    dy as f32,
                    (x + dx) as f32,
                    (y + dy) as f32,
                );
            }
        });
        let weak = view.downgrade();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(view) = weak.upgrade()
                && let Some(s) = view_selection(&view)
                && s.dragging.replace(false)
            {
                // X11 / Wayland: what is selected is the primary selection.
                if let Some(text) = selected_text(&view) {
                    view.primary_clipboard().set_text(&text);
                }
            }
        });
        let weak = view.downgrade();
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            use gtk::gdk::{Key, ModifierType};
            let ctrl = modifiers.contains(ModifierType::CONTROL_MASK);
            match key {
                Key::c | Key::C | Key::Insert if ctrl => copy(&view),
                Key::a | Key::A if ctrl => select_all(&view),
                // Without a selection Escape goes on (to going back).
                Key::Escape if view_selection(&view).is_some_and(|s| s.range.get().is_some()) => {
                    select(&view, None)
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        for c in &selection.controllers {
            view.add_controller(c.clone());
        }
        // The window menu's and the context menu's Copy and Select All.
        let action = |name: &str, f: fn(&NshView)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = view.downgrade();
            action.connect_activate(move |_, _| {
                if let Some(view) = weak.upgrade() {
                    f(&view);
                }
            });
            let group = gio::SimpleActionGroup::new();
            group.add_action(&action);
            group
        };
        view.insert_action_group("clipboard", Some(&action("copy", copy)));
        view.insert_action_group("selection", Some(&action("select-all", select_all)));
        selection
    }

    /// Takes the controllers off `view` (its text is no longer
    /// selectable).
    fn uninstall(&self, view: &NshView) {
        self.range.set(None);
        self.watch_outside(view, false);
        for c in &self.controllers {
            view.remove_controller(c);
        }
        view.insert_action_group("clipboard", None::<&gio::ActionGroup>);
        view.insert_action_group("selection", None::<&gio::ActionGroup>);
        self.release(view);
    }

    /// The mouse, still down, selects no more: moving on would select
    /// again, and take the focus with it.
    fn stop_drag(&self) {
        // Not dragging first: the reset's `drag-end` must not copy the
        // partial selection to the primary selection.
        self.dragging.set(false);
        if let Some(drag) = self.controllers[1].downcast_ref::<gtk::Gesture>() {
            drag.reset();
        }
    }

    /// Gives up what a selection took of the keyboard: GTK leaves the
    /// focus on a widget that stops being focusable, and a focused view
    /// still takes Ctrl+A, Ctrl+C and Ctrl+Insert for a selection that is
    /// no more (`key_focus::blur` releases it the same way).
    fn release(&self, view: &NshView) {
        view.set_focusable(false);
        crate::key_focus::blur(view);
    }

    /// Starts or stops clearing the selection as a press or the keyboard
    /// focus goes outside `view`.
    fn watch_outside(&self, view: &NshView, on: bool) {
        if let Some((window, controller, handler)) = self.outside.take() {
            window.remove_controller(&controller);
            window.disconnect(handler);
        }
        if !on {
            return;
        }
        let Some(window) = view.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let legacy = gtk::EventControllerLegacy::new();
        legacy.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = view.downgrade();
        legacy.connect_event(move |c, event| {
            if event.event_type() != gtk::gdk::EventType::ButtonPress
                && event.event_type() != gtk::gdk::EventType::TouchBegin
            {
                return glib::Propagation::Proceed;
            }
            let Some(view) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let stays = c
                .widget()
                .and_then(|root| {
                    let (x, y) = event.position()?;
                    let (sx, sy) = root.native()?.surface_transform();
                    let (x, y) = (x - sx, y - sy);
                    let hit = root.pick(x, y, gtk::PickFlags::DEFAULT)?;
                    if hit == *view.upcast_ref::<gtk::Widget>() || hit.is_ancestor(&view) {
                        return Some(true);
                    }
                    // A control may act on what is selected.
                    let mut top = view.clone();
                    while let Some(parent) = top.parent_view() {
                        top = parent;
                    }
                    let at = gtk::graphene::Point::new(x as f32, y as f32);
                    let at = root.compute_point(&top, &at)?;
                    Some(crate::input::press_keeps_selection(&top, at.x(), at.y()))
                })
                .unwrap_or_default();
            if !stays {
                // Later: the controller is not removed while it runs.
                glib::idle_add_local_once(move || select(&view, None));
            }
            glib::Propagation::Proceed
        });
        window.add_controller(legacy.clone());
        let weak = view.downgrade();
        let handler = window.connect_focus_widget_notify(move |window| {
            if let Some(view) = weak.upgrade()
                && crate::key_focus::settled_outside(window, &view)
            {
                clear_selection(&view);
            }
        });
        self.outside
            .replace(Some((window, legacy.upcast(), handler)));
    }
}

/// A JS responder at `responder` took the pointer: selectable text around
/// it (a code block's scroll bar in a `TextView`) stops its drag and selects
/// nothing, as the control drags instead.
pub(crate) fn responder_granted(responder: &NshView) {
    let mut current = Some(responder.clone());
    while let Some(view) = current {
        if let Some(s) = view_selection(&view) {
            s.stop_drag();
            if s.range.get().is_some() {
                select(&view, None);
            }
        }
        current = view.parent_view();
    }
}

/// The selection of `view`'s text, if it is selectable.
fn view_selection(view: &NshView) -> Option<Rc<Selection>> {
    view.state().text.as_ref()?.selection.clone()
}

/// The event a gesture handles comes from a touchscreen, which scrolls
/// rather than selects.
fn from_touch(c: &gtk::EventController) -> bool {
    c.current_event_device()
        .is_some_and(|d| d.source() == gtk::gdk::InputSource::Touchscreen)
        || c.current_event().is_some_and(|e| e.is_pointer_emulated())
}

/// Sets `view`'s selection (`None` or empty clears it), taking keyboard
/// focus while it has one.
fn select(view: &NshView, range: Option<(u32, u32)>) {
    let Some(s) = view_selection(view) else {
        return;
    };
    let range = range.filter(|(a, b)| a < b);
    if s.range.replace(range) == range {
        return;
    }
    view.queue_draw();
    match range {
        Some(_) => {
            if !view.has_focus() {
                view.set_focusable(true);
                view.grab_focus();
            }
            if s.outside.borrow().is_none() {
                s.watch_outside(view, true);
            }
        }
        None => {
            s.watch_outside(view, false);
            s.release(view);
        }
    }
}

/// Clears the selection of `view`'s own text, its focus and the drag
/// selecting it.
pub(crate) fn clear_selection(view: &NshView) {
    if let Some(s) = view_selection(view) {
        s.stop_drag();
    }
    select(view, None);
}

/// A press of the primary button (`n`: the click count).
fn pressed(view: &NshView, n: i32, x: f32, y: f32, modifiers: gtk::gdk::ModifierType) {
    // In a selectable view the area selects (`selectable_view.rs`).
    let Some(s) = view_selection(view).filter(|_| crate::selectable_view::area_of(view).is_none())
    else {
        return;
    };
    let (caret, char_index, text, over_press) = {
        let state = view.state();
        let Some(drawn) = &state.text else { return };
        let Some(layout) = drawn.layout.downcast::<LinuxLayout>() else {
            return;
        };
        let (lx, ly) = (x - drawn.content.origin.x.0, y - drawn.content.origin.y.0);
        let char_index = char_at(&state, x, y);
        let press = [EventKind::Press, EventKind::LongPress, EventKind::PressDown];
        let over_press = press.iter().any(|&k| state.events.contains(k))
            || char_index
                .and_then(|i| drawn.text.link_at(i))
                .is_some_and(|l| press.iter().any(|&k| l.events.contains(k)));
        (
            layout.hit_test(lx, ly).offset,
            char_index,
            drawn.text.clone(),
            over_press,
        )
    };
    s.over_press.set(over_press);
    let at = char_index.unwrap_or(caret);
    match n {
        1 if modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK) => {
            // Extends from the end away from the press.
            let anchor = match s.range.get() {
                Some((a, b)) if caret <= a => (b, b),
                Some((a, _)) => (a, a),
                None => (caret, caret),
            };
            s.anchor.set(anchor);
            s.unit.set(Unit::Char);
            s.dragging.set(true);
            select(view, Some(extend(&text.text, anchor, caret, Unit::Char)));
        }
        1 => {
            s.anchor.set((caret, caret));
            s.unit.set(Unit::Char);
            s.dragging.set(false);
            select(view, None);
        }
        n => {
            let unit = if n == 2 { Unit::Word } else { Unit::Paragraph };
            let range = unit_at(&text.text, at, unit);
            s.anchor.set(range);
            s.unit.set(unit);
            s.dragging.set(true);
            select(view, Some(range));
        }
    }
}

/// The pressed mouse moved by `(dx, dy)` to `(x, y)` (view coordinates).
fn dragged(view: &NshView, dx: f32, dy: f32, x: f32, y: f32) {
    let Some(s) = view_selection(view).filter(|_| crate::selectable_view::area_of(view).is_none())
    else {
        return;
    };
    if !s.dragging.get() {
        let slop = if s.over_press.get() {
            SELECT_SLOP_PRESS
        } else {
            SELECT_SLOP
        };
        if dx.hypot(dy) <= slop {
            return;
        }
        s.dragging.set(true);
    }
    let range = {
        let state = view.state();
        let Some(drawn) = &state.text else { return };
        let Some(layout) = drawn.layout.downcast::<LinuxLayout>() else {
            return;
        };
        let caret = layout
            .hit_test(x - drawn.content.origin.x.0, y - drawn.content.origin.y.0)
            .offset;
        extend(&drawn.text.text, s.anchor.get(), caret, s.unit.get())
    };
    select(view, Some(range));
}

/// Selects all of `view`'s text.
fn select_all(view: &NshView) {
    let len = view.state().text.as_ref().map_or(0, |t| t.text.len_utf16());
    select(view, Some((0, len)));
}

/// Whether `view` (selectable text) has a selection to copy.
pub(crate) fn has_selection(view: &NshView) -> bool {
    selected_text(view).is_some()
}

/// Copies the selection to the clipboard.
fn copy(view: &NshView) {
    if let Some(text) = selected_text(view) {
        view.clipboard().set_text(&text);
    }
}

/// The selected text as a copy gives it ([`nsh_core::AttributedText::copied_text`]).
fn selected_text(view: &NshView) -> Option<String> {
    let (a, b) = view_selection(view)?.range.get()?;
    let state = view.state();
    Some(state.text.as_ref()?.text.copied_text(a..b)).filter(|t| !t.is_empty())
}

/// The selection from `anchor` (a range) to `caret`, by `unit`.
fn extend(text: &str, anchor: (u32, u32), caret: u32, unit: Unit) -> (u32, u32) {
    let (a, b) = match unit {
        Unit::Char => (caret, caret),
        // The unit after the caret going forward, before it going back.
        _ if caret >= anchor.1 => unit_at(text, caret.saturating_sub(1).max(anchor.0), unit),
        _ => unit_at(text, caret, unit),
    };
    (a.min(anchor.0), b.max(anchor.1))
}

/// A character's class for word selection.
fn word_class(c: char) -> u8 {
    let cjk = matches!(c as u32,
        0x2E80..=0x2FDF | 0x3040..=0x30FF | 0x3100..=0x31FF | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF);
    if c.is_whitespace() {
        0
    } else if cjk {
        2
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        3
    }
}

/// The word or paragraph (`unit`) holding the character at `index`
/// (UTF-16): a run of letters and digits (apostrophes inside them too),
/// of CJK characters or of spaces, or one other character.
fn unit_at(text: &str, index: u32, unit: Unit) -> (u32, u32) {
    let chars: Vec<(u32, char)> = text
        .chars()
        .scan(0u32, |at, c| {
            let i = *at;
            *at += c.len_utf16() as u32;
            Some((i, c))
        })
        .collect();
    let len = chars.last().map_or(0, |&(i, c)| i + c.len_utf16() as u32);
    let Some(k) = chars.iter().rposition(|&(i, _)| i <= index) else {
        return (0, 0);
    };
    let end_of = |j: usize| chars.get(j).map_or(len, |&(i, _)| i);
    match unit {
        Unit::Char => (chars[k].0, end_of(k + 1)),
        Unit::Paragraph => {
            let sep = |c: char| matches!(c, '\n' | '\r' | '\u{2029}');
            let start = chars[..k]
                .iter()
                .rposition(|&(_, c)| sep(c))
                .map_or(0, |j| j + 1);
            let end = chars[k..]
                .iter()
                .position(|&(_, c)| sep(c))
                .map_or(chars.len(), |j| k + j);
            (end_of(start), end_of(end))
        }
        Unit::Word => {
            let class = |j: usize| {
                let c = chars[j].1;
                let word = |j: Option<usize>| {
                    j.and_then(|j| chars.get(j))
                        .is_some_and(|&(_, c)| word_class(c) == 1)
                };
                if matches!(c, '\'' | '\u{2019}') && word(j.checked_sub(1)) && word(Some(j + 1)) {
                    1
                } else {
                    word_class(c)
                }
            };
            let own = class(k);
            if own == 3 {
                return (chars[k].0, end_of(k + 1));
            }
            let mut start = k;
            while start > 0 && class(start - 1) == own {
                start -= 1;
            }
            let mut end = k + 1;
            while end < chars.len() && class(end) == own {
                end += 1;
            }
            (chars[start].0, end_of(end))
        }
    }
}

impl LinuxLayout {
    /// Fills `out` with the clusters of `line` in visual order (left to
    /// right), their `end`s not yet set (see [`Self::set_ends`]).
    fn line_clusters(&self, line: &Line, out: &mut Vec<Cluster>) {
        out.clear();
        let Some(runs) = self.runs.get(line.runs.clone()) else {
            return;
        };
        for run in runs {
            let mut gx = run.x;
            for g in &run.glyphs {
                let w = from_pango(g.width);
                match out.last_mut() {
                    // Glyphs of one cluster (a ligature, a base and its
                    // marks) are one stop for the caret.
                    Some(c)
                        if c.start == g.index && c.rtl == run.rtl && c.ellipsis == run.ellipsis =>
                    {
                        c.x1 = gx + w;
                    }
                    _ => out.push(Cluster {
                        x0: gx,
                        x1: gx + w,
                        start: g.index,
                        end: g.index,
                        rtl: run.rtl,
                        ellipsis: run.ellipsis,
                    }),
                }
                gx += w;
            }
        }
        // Attachments have no glyph: they stand where their placeholder
        // was laid out, in the direction of the text next to them.
        for (&(index, width), at) in self.attachment_extents.iter().zip(&self.attachments) {
            let Some((x, _)) = *at else { continue };
            if index < line.info.start || index >= line.info.end {
                continue;
            }
            let at = out.partition_point(|c| c.x0 < x);
            let rtl = at
                .checked_sub(1)
                .and_then(|i| out.get(i))
                .or(out.get(at))
                .is_some_and(|c| c.rtl);
            out.insert(
                at,
                Cluster {
                    x0: x,
                    x1: x + width,
                    start: index,
                    end: index,
                    rtl,
                    ellipsis: false,
                },
            );
        }
    }

    /// Sets the end of each of `clusters` (those of `line`): where the next
    /// cluster in the text starts, the line's end for the last.
    fn set_ends(line: &Line, clusters: &mut [Cluster]) {
        let mut starts: Vec<u32> = clusters.iter().map(|c| c.start).collect();
        starts.sort_unstable();
        starts.dedup();
        for c in clusters {
            let next = starts.get(starts.partition_point(|&s| s <= c.start));
            c.end = next.copied().unwrap_or(line.info.end).max(c.start);
        }
    }

    /// The places the caret has on `line`: the x and the text offset of its
    /// clusters' edges, from the leftmost cluster to the rightmost. Kept
    /// with the line: moving the caret through right-to-left text asks for
    /// every caret of a line.
    fn edges<'a>(&self, line: &'a Line) -> &'a [(f32, u32)] {
        line.edges.get_or_init(|| {
            let mut clusters = Vec::new();
            self.line_clusters(line, &mut clusters);
            Self::set_ends(line, &mut clusters);
            clusters
                .iter()
                .flat_map(|c| [(c.x0, c.left_offset()), (c.x1, c.right_offset())])
                .collect()
        })
    }

    /// The caret position nearest `(x, y)` in content coordinates: on the
    /// line at that height (the first above the text, the last below it), at
    /// the cluster edge nearest x. The end of a wrapped line is
    /// [`Affinity::Upstream`], which keeps the caret on that line rather
    /// than at the start of the next.
    pub(crate) fn hit_test(&self, x: f32, y: f32) -> TextPosition {
        let Some(i) = self
            .lines
            .iter()
            .position(|l| y < (l.info.y + l.info.height).0)
            .or(self.lines.len().checked_sub(1))
        else {
            return TextPosition::default();
        };
        let Some(line) = self.lines.get(i) else {
            return TextPosition::default();
        };
        // Distance and offset of the nearest edge; a tie goes to the later
        // edge, so that where a wrapped line's trailing space has no width
        // the caret lands after it.
        let mut best: Option<(f32, u32)> = None;
        for &(edge, offset) in self.edges(line) {
            let d = (x - edge).abs();
            if best.is_none_or(|b| d <= b.0) {
                best = Some((d, offset));
            }
        }
        let offset = best.map_or(line.info.start, |b| b.1);
        // A line that goes on in the next without a break between ended by
        // wrapping.
        let wrapped = i
            .checked_add(1)
            .and_then(|n| self.lines.get(n))
            .is_some_and(|next| next.info.start == line.info.end);
        let affinity = if wrapped && offset == line.info.end && offset > line.info.start {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        TextPosition::new(offset, affinity)
    }

    /// The index of the line the caret at `position` is on (as
    /// [`TextPosition::line`] says, without copying the lines out).
    fn line_of(&self, position: TextPosition) -> Option<usize> {
        position.line_in(self.lines.iter().map(|l| l.info.start..l.info.end))
    }

    /// The caret at `position` (content coordinates): no width, as high as
    /// its line, at the cluster edge of that offset (the nearest, where the
    /// offset is not an edge). `None` without lines.
    pub(crate) fn caret_rect(&self, position: TextPosition) -> Option<Bounds<Points>> {
        let line = self.lines.get(self.line_of(position)?)?;
        let mut best: Option<(u32, f32)> = None;
        for &(edge, offset) in self.edges(line) {
            let d = offset.abs_diff(position.offset);
            if best.is_none_or(|b| d < b.0) {
                best = Some((d, edge));
            }
        }
        let x = best.map_or(line.info.x.0, |b| b.1);
        Some(Bounds::new(
            nsh_core::geometry::point(Points(x), line.info.y),
            nsh_core::geometry::size(Points(0.0), line.info.height),
        ))
    }

    /// Calls `f(x, y, width, height, radius, color)` with the boxes
    /// (content coordinates) of the span backgrounds of `text`.
    fn background_rects(
        &self,
        text: &AttributedText,
        mut f: impl FnMut(f32, f32, f32, f32, f32, nsh_core::Color),
    ) {
        for line in &self.lines {
            let runs = &self.runs[line.runs.clone()];
            if runs.is_empty() {
                continue;
            }
            let baseline = line.baseline;
            let mut pieces: Vec<_> = runs
                .iter()
                .flat_map(|run| {
                    let mut gx = run.x;
                    // A shifted run's box goes with its glyphs.
                    let shift = baseline - run.baseline;
                    let (ascent, descent) = run.font.extents;
                    let (ascent, descent) = (ascent + shift, descent - shift);
                    run.glyphs.iter().map(move |g| {
                        let x = gx;
                        let width = from_pango(g.width);
                        gx += width;
                        nsh_core::LinePiece {
                            x: Points(x),
                            width: Points(width),
                            background: text.background_at(g.index),
                            ascent: Points(ascent),
                            descent: Points(descent),
                        }
                    })
                })
                .collect();
            // Attachments hold no glyphs: their room (a span's padding
            // too) is in the background of their span.
            let range = line.info.start..line.info.end;
            let before = pieces.len();
            for (&(index, width), at) in self.attachment_extents.iter().zip(&self.attachments) {
                if let (true, Some((x, _))) = (range.contains(&index), at) {
                    pieces.push(nsh_core::LinePiece {
                        x: Points(*x),
                        width: Points(width),
                        background: text.background_at(index),
                        ascent: Points(0.0),
                        descent: Points(0.0),
                    });
                }
            }
            if pieces.len() > before {
                pieces.sort_by(|a, b| a.x.0.total_cmp(&b.x.0));
            }
            let clip = (line.info.x, line.info.x + line.info.width);
            nsh_core::BackgroundBox::join(pieces, clip, |b| {
                f(
                    b.x.0,
                    baseline - b.ascent.0,
                    b.width.0,
                    (b.ascent + b.descent).0,
                    b.radius().0,
                    b.background.color,
                );
            });
        }
    }

    /// Appends to `out` the rectangles (content coordinates) that
    /// highlight the characters of `range`: per line, the spans of
    /// selected glyphs and attachments, line high, through the line's end
    /// where the range goes on past it.
    pub(crate) fn range_rects(&self, range: std::ops::Range<u32>, out: &mut Vec<Bounds<Points>>) {
        if range.start >= range.end {
            return;
        }
        for line in self
            .lines
            .iter()
            .filter(|l| l.info.start < range.end && range.start < l.info.end)
        {
            let (y, h) = (line.info.y, line.info.height);
            let first = out.len();
            // The piece of the last selected character in the text (index in
            // `out`, offset, direction): the one a range going on past the
            // line extends.
            let mut last: Option<(usize, u32, bool)> = None;
            let runs = self.runs.get(line.runs.clone()).unwrap_or_default();
            for run in runs.iter().filter(|r| !r.ellipsis) {
                let mut gx = run.x;
                for g in &run.glyphs {
                    let w = from_pango(g.width);
                    if range.contains(&g.index) {
                        if last.is_none_or(|l| g.index >= l.1) {
                            last = Some((out.len(), g.index, run.rtl));
                        }
                        out.push(Bounds::new(
                            nsh_core::geometry::point(Points(gx), y),
                            nsh_core::geometry::size(Points(w), h),
                        ));
                    }
                    gx += w;
                }
            }
            let line_rtl = runs.first().is_some_and(|r| r.rtl);
            for (&(index, width), at) in self.attachment_extents.iter().zip(&self.attachments) {
                if let Some((x, _)) = *at
                    && range.contains(&index)
                    && index >= line.info.start
                    && index < line.info.end
                {
                    if last.is_none_or(|l| index >= l.1) {
                        last = Some((out.len(), index, line_rtl));
                    }
                    out.push(Bounds::new(
                        nsh_core::geometry::point(Points(x), y),
                        nsh_core::geometry::size(Points(width), h),
                    ));
                }
            }
            if range.end > line.info.end
                && let Some((at, _, rtl)) = last
                && let Some(piece) = out.get_mut(at)
            {
                let right = piece.origin.x.0 + piece.size.width.0;
                if rtl {
                    piece.origin.x = line.info.x;
                    piece.size.width = Points(right - line.info.x.0);
                } else {
                    let edge = (line.info.x + line.info.width).0;
                    piece.size.width = Points((edge - piece.origin.x.0).max(piece.size.width.0));
                }
            }
            // Left to right, adjacent pieces joined.
            let Some(pieces) = out.get_mut(first..) else {
                continue;
            };
            pieces.sort_unstable_by(|a, b| a.origin.x.0.total_cmp(&b.origin.x.0));
            let mut kept = first;
            for read in first..out.len() {
                let Some(piece) = out.get(read).copied() else {
                    break;
                };
                let joined = kept
                    .checked_sub(1)
                    .filter(|&k| k >= first)
                    .and_then(|k| out.get_mut(k))
                    .filter(|p| piece.origin.x.0 <= p.origin.x.0 + p.size.width.0 + 0.5);
                match joined {
                    Some(p) => {
                        let right = (piece.origin.x.0 + piece.size.width.0)
                            .max(p.origin.x.0 + p.size.width.0);
                        p.size.width = Points(right - p.origin.x.0);
                    }
                    None => {
                        if let Some(slot) = out.get_mut(kept) {
                            *slot = piece;
                        }
                        kept += 1;
                    }
                }
            }
            out.truncate(kept);
        }
    }
}

/// `data`'s first font, if it has the tables every font does.
fn parse_font(data: &[u8]) -> Result<skrifa::FontRef<'_>, String> {
    use skrifa::raw::TableProvider as _;
    let font = skrifa::FontRef::from_index(data, 0).map_err(|e| e.to_string())?;
    font.head().map_err(|e| e.to_string())?;
    Ok(font)
}

/// A font's non-empty family names in Unicode encodings (the Unicode
/// platform, or Windows' symbol or BMP encoding): typographic (name 16)
/// and family (name 1).
fn family_names<'a>(font: &skrifa::FontRef<'a>) -> impl Iterator<Item = String> + 'a {
    use skrifa::raw::{TableProvider as _, types::NameId};
    let name = font.name().ok();
    let data = name.as_ref().map(|n| n.string_data());
    name.into_iter()
        .flat_map(|n| n.name_record().iter())
        .filter(|r| {
            matches!(
                r.name_id(),
                NameId::TYPOGRAPHIC_FAMILY_NAME | NameId::FAMILY_NAME
            ) && matches!((r.platform_id(), r.encoding_id()), (0, _) | (3, 0 | 1))
        })
        .filter_map(move |r| r.string(data?).ok())
        .map(|s| s.chars().collect::<String>())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_translucent_selection_color_is_drawn_as_written() {
        let tint = |color| {
            selection_tint(&AttributedText {
                selection_color: color,
                ..Default::default()
            })
        };
        assert_eq!(tint(Some(Color(0x2563_eb33))), Color(0x2563_eb33));
        // An opaque color is a tint, at about 30%.
        assert_eq!(tint(Some(Color(0x2563_ebff))), Color(0x2563_eb4d));
        assert_eq!(tint(None), Color(0x007a_ff4d));
    }

    /// #2504: the engine measures on its own thread while the main thread
    /// draws with cairo-ft. Over more than ten font files, cairo-ft evicts
    /// faces across threads unsafely, so the engine must not use it.
    ///
    /// The race runs in a process of its own (#3531): in this binary the
    /// tests' GTK thread draws with cairo-ft too, for other tests' frames,
    /// so racing it here would crash that thread instead of testing the
    /// engine.
    #[test]
    fn engine_measuring_does_not_race_main_thread_cairo() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "text::tests::engine_measuring_races_main_thread_cairo_worker",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // The worker reports whether it raced, so a filter that matches no
        // test cannot pass silently.
        assert!(
            output.status.success() && log.contains(RACE_DONE),
            "cairo race worker: {}\n{log}",
            output.status
        );
    }

    const RACE_DONE: &str = "cairo race worker:";

    /// The race for [`engine_measuring_does_not_race_main_thread_cairo`],
    /// run in its own process.
    #[test]
    #[ignore = "run in its own process by engine_measuring_does_not_race_main_thread_cairo"]
    fn engine_measuring_races_main_thread_cairo_worker() {
        use pangocairo::cairo;
        let families: Vec<String> = {
            let map = pangocairo::FontMap::new();
            let mut f: Vec<String> = map
                .list_families()
                .iter()
                .map(|f| f.name().to_string())
                .collect();
            f.sort();
            f.dedup();
            f.into_iter().take(30).collect()
        };
        if families.len() <= 10 {
            // Too few fonts to reach cairo's face eviction.
            println!("{RACE_DONE} skipped, {} families", families.len());
            return;
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let engine_families = families.clone();
        let engine_stop = stop.clone();
        let engine = std::thread::spawn(move || {
            let engine = PangoTextEngine::new("sans-serif".into());
            let mut size = 6.0;
            while !engine_stop.load(std::sync::atomic::Ordering::Relaxed) {
                for family in &engine_families {
                    size = if size > 40.0 { 6.0 } else { size + 0.37 };
                    let layout = pango::Layout::new(&engine.ltr);
                    let mut desc = pango::FontDescription::from_string(family);
                    desc.set_absolute_size(size * pango::SCALE as f64);
                    layout.set_font_description(Some(&desc));
                    layout.set_width(80 * pango::SCALE);
                    layout.set_text("The quick brown fox jumps 0123");
                    assert!(layout.line_count() > 0);
                }
            }
        });
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 64, 64).unwrap();
        let cr = cairo::Context::new(&surface).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut size = 6.0;
        while std::time::Instant::now() < end {
            for family in &families {
                size = if size > 40.0 { 6.0 } else { size + 0.41 };
                cr.select_font_face(family, cairo::FontSlant::Normal, cairo::FontWeight::Normal);
                cr.set_font_size(size);
                let _ = cr.text_extents("Pack my box with five dozen");
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        engine.join().unwrap();
        println!("{RACE_DONE} raced {} families", families.len());
    }

    #[test]
    fn utf16_offsets_of_bytes() {
        // "a" 1 byte / 1 unit, "é" 2 / 1, "中" 3 / 1, "😀" 4 / 2.
        let t = utf16_offsets("aé中😀b");
        assert_eq!(t.len(), "aé中😀b".len() + 1);
        assert_eq!(t[0], 0);
        assert_eq!(t[1], 1);
        assert_eq!(t[3], 2);
        assert_eq!(t[6], 3);
        assert_eq!(t[10], 5);
        assert_eq!(t[11], 6);
        // Inside a character: the character's offset.
        assert_eq!(t[2], 1);
        assert_eq!(t[8], 3);
        assert_eq!(&*utf16_offsets(""), &[0]);
    }

    #[test]
    fn utf16_to_byte_offsets() {
        let s = "aé中😀b";
        assert_eq!(utf16_to_byte(s, (0, 0), 0), 0);
        assert_eq!(utf16_to_byte(s, (0, 0), 1), 1);
        assert_eq!(utf16_to_byte(s, (0, 0), 2), 3);
        assert_eq!(utf16_to_byte(s, (0, 0), 3), 6);
        assert_eq!(utf16_to_byte(s, (0, 0), 5), 10);
        // Inside the surrogate pair: after the character.
        assert_eq!(utf16_to_byte(s, (0, 0), 4), 10);
        // Walking on from an earlier boundary.
        assert_eq!(utf16_to_byte(s, (3, 2), 5), 10);
        // Past the end.
        assert_eq!(utf16_to_byte(s, (0, 0), 99), s.len());
    }

    #[test]
    fn families() {
        assert_eq!(resolve_family(r#"'A\\B', 'A\"B'"#, "X"), "A\\B,A\"B");
        assert_eq!(resolve_family("Inter", "Adwaita Sans"), "Inter");
        assert_eq!(resolve_family("system-ui", "Adwaita Sans"), "Adwaita Sans");
        assert_eq!(resolve_family("ui-monospace", "X"), "monospace");
        assert_eq!(
            resolve_family("\"Fira Code\", ui-monospace, monospace", "X"),
            "Fira Code,monospace,monospace"
        );
        assert_eq!(resolve_family(" , ", "X"), "X");
        assert_eq!(
            resolve_family("'ACME, Inc', \"serif\", Inter", "X"),
            "serif,Inter"
        );
    }

    fn text(parts: &[(&str, ResolvedTextStyle)]) -> AttributedText {
        let mut t = AttributedText::default();
        for (s, style) in parts {
            t.push(s, *style);
        }
        t
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn font_features_change_measured_width() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let font = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery/fonts/Pacifico-Regular.ttf"),
        )
        .expect("OFL font fixture");
        engine.register_font(&font).unwrap();
        let width = |features| {
            let style = ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new("Pacifico")),
                font_size: Points(40.0),
                font_feature_settings: nsh_core::FontFeatureSettings::parse(features).unwrap(),
                ..Default::default()
            };
            engine
                .measure(&engine.prepare(&text(&[("1111", style)])), None)
                .width
        };
        let normal = width("normal");
        assert!(width("'sups' 1") > normal);
        assert_eq!(width("'sups' 0"), normal);
        assert_eq!(width("normal"), normal);
    }

    #[test]
    fn font_variations_change_measured_width() {
        let engine = PangoTextEngine::new("sans-serif".into());
        // Adwaita Sans (OFL), subset to H with the wght and opsz axes.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../nsh-platform-web/tests/fonts/AdwaitaSans-Var-Subset.ttf");
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        engine.register_font(&bytes).unwrap();
        let width = |axes, font_weight| {
            let style = ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new("Adwaita Sans")),
                font_size: Points(40.0),
                font_weight,
                font_variation_settings: nsh_core::FontVariationSettings::parse(axes).unwrap(),
                ..Default::default()
            };
            engine
                .measure(&engine.prepare(&text(&[("HHHHHHHH", style)])), None)
                .width
        };
        let normal = width("normal", 400);
        // Both ends of the axis: the platform may pick one by the font size.
        let small = width("'opsz' 14", 400);
        let display = width("'opsz' 32", 400);
        assert!((display - small).abs() > Points(1.0));
        // The weight stays, and a `wght` axis wins over it, as in CSS.
        let bold = width("normal", 900);
        assert!((bold - normal).abs() > Points(1.0));
        assert!((width("'opsz' 32", 900) - display).abs() > Points(1.0));
        assert_eq!(width("'wght' 900", 400), bold);
        assert_eq!(width("normal", 400), normal);
        // A nested `normal` resets the paragraph's.
        let style = |axes| ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new("Adwaita Sans")),
            font_size: Points(40.0),
            font_variation_settings: nsh_core::FontVariationSettings::parse(axes).unwrap(),
            ..Default::default()
        };
        let mut nested = text(&[("HHHHHHHH", style("normal"))]);
        nested.paragraph_strut = Some(style("'wght' 900"));
        assert_eq!(engine.measure(&engine.prepare(&nested), None).width, normal);
    }

    /// Sweeps `t` from 400pt down to 35pt and back up in sub-point steps,
    /// keeping one prepared text across every width, and checks that at
    /// each width it measures and lays out exactly as a text prepared
    /// afresh at that width: every line's offsets, position, size and
    /// baseline, and every glyph. `reflows` is the width range where the
    /// kept text must have been re-broken from its shaped-once glyphs.
    fn assert_kept_breaks_as_fresh(
        engine: &PangoTextEngine,
        t: &AttributedText,
        reflows: Option<std::ops::Range<f32>>,
    ) {
        let s = &t.text;
        let kept = engine.prepare(t);
        let mut widths: Vec<f32> = (0..500).map(|i| 400.0 - i as f32 * 0.73).collect();
        widths.extend((0..500).map(|i| 35.0 + i as f32 * 0.79));
        for w in widths {
            let fresh = engine.prepare(t);
            let a = engine.measure(&kept, Some(Points(w)));
            let b = engine.measure(&fresh, Some(Points(w)));
            if reflows.as_ref().is_some_and(|r| r.contains(&w)) {
                assert!(kept.reflowed.borrow().is_some(), "{s:?} reflowed at {w}");
            }
            let la = engine.layout(&kept, a);
            let lb = engine.layout(&fresh, b);
            let (ka, kb) = (
                la.downcast::<LinuxLayout>().unwrap(),
                lb.downcast::<LinuxLayout>().unwrap(),
            );
            assert_eq!(ka.lines.len(), kb.lines.len(), "{s:?} at {w}");
            for (x, y) in ka.lines.iter().zip(&kb.lines) {
                let (i, j) = (&x.info, &y.info);
                assert_eq!((i.start, i.end), (j.start, j.end), "{s:?} at {w}");
                for (u, v) in [
                    (i.x, j.x),
                    (i.y, j.y),
                    (i.width, j.width),
                    (i.height, j.height),
                    (i.ascender, j.ascender),
                    (i.descender, j.descender),
                    (i.cap_height, j.cap_height),
                    (i.x_height, j.x_height),
                    (Points(x.baseline), Points(y.baseline)),
                ] {
                    assert!((u - v).0.abs() < 0.01, "{s:?} at {w}: {i:?} {j:?}");
                }
                let glyphs =
                    |l: &LinuxLayout, line: &Line| -> Vec<(u32, i32, u32, f32, Arc<str>)> {
                        l.runs[line.runs.clone()]
                            .iter()
                            .flat_map(|r| {
                                r.glyphs.iter().map(move |g| {
                                    (g.id, g.width, g.index, r.baseline, r.font.desc.clone())
                                })
                            })
                            .collect()
                    };
                assert_eq!(glyphs(ka, x), glyphs(kb, y), "{s:?} at {w}");
            }
            assert!(
                (a.width - b.width).0.abs() < 0.01 && (a.height - b.height).0.abs() < 0.01,
                "{s:?} at {w}: {a:?} {b:?}"
            );
        }
    }

    /// A wrapped layout kept across a width change (its lines break the
    /// same) measures and breaks as one laid out again at that width,
    /// narrowing and widening, over spaces, hyphens, soft hyphens, CJK
    /// and a word too long for a line.
    #[test]
    fn kept_layouts_break_as_fresh_ones() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle::default();
        for s in [
            "The quick brown fox jumps over the lazy dog, again and again.",
            "co-operate  with  well-known\u{AD}hyphen\u{AD}ation and spaces   ",
            "中文排版测试，一行一行地断开。Mixed 英文 words here.",
            "Supercalifragilisticexpialidocious_without_any_break short words",
            "One\nTwo lines after a break, then more words to wrap around",
            "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud.",
            "Kerning: AV To Wa Ty fi ffl  double  spaces, trailing   ",
            "Word/slash-dash (paren) \"quote\" 12,345.67 end",
            "1. lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore ",
        ] {
            let reflows = (s.starts_with("Lorem") || s.starts_with("1.")).then_some(150.0..399.0);
            assert_kept_breaks_as_fresh(&engine, &text(&[(s, style)]), reflows);
        }
    }

    /// Paragraphs of several runs (bold, italic, inline code in another
    /// font and size, a larger span, fixed and natural line heights,
    /// fallback fonts) re-break from their shaped-once glyphs and still
    /// break, box and place every line as a fresh layout does.
    #[test]
    fn kept_rich_paragraphs_break_as_fresh_ones() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let body = ResolvedTextStyle {
            font_size: Points(15.0),
            ..Default::default()
        };
        let bold = ResolvedTextStyle {
            font_weight: 700,
            ..body
        };
        let italic = ResolvedTextStyle {
            italic: true,
            ..body
        };
        let code = ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new("monospace")),
            font_size: Points(13.0),
            ..body
        };
        let big = ResolvedTextStyle {
            font_size: Points(24.0),
            ..body
        };
        let spaced = |s: ResolvedTextStyle, h: f32| ResolvedTextStyle {
            line_height: Points(h),
            ..s
        };
        let paragraph = |b: ResolvedTextStyle, i: ResolvedTextStyle, c: ResolvedTextStyle| {
            text(&[
                ("Run ", b),
                ("cargo test --workspace", c),
                (" before you push, then ", b),
                ("read", i),
                (" the output: a ", b),
                (
                    "failing",
                    ResolvedTextStyle {
                        font_weight: 700,
                        ..b
                    },
                ),
                (" test names the file and line, and ", b),
                ("git diff", c),
                (
                    " shows what changed since the last commit on this branch.",
                    b,
                ),
            ])
        };
        let natural = paragraph(body, italic, code);
        let fixed = paragraph(spaced(body, 22.0), spaced(italic, 22.0), spaced(code, 22.0));
        // Inline code on a taller line height of its own: only the lines
        // it lands on grow.
        let mixed = paragraph(spaced(body, 22.0), spaced(italic, 22.0), spaced(code, 30.0));
        let bullet = text(&[
            ("\u{2022} ", body),
            ("Lines", bold),
            (" grow where a ", body),
            ("larger span", big),
            (
                " lands on them and shrink back on the lines without it, as the paragraph wraps narrower and wider.",
                body,
            ),
        ]);
        for t in [&natural, &fixed, &mixed, &bullet] {
            assert_kept_breaks_as_fresh(&engine, t, Some(150.0..399.0));
        }
        // Fallback fonts (emoji) and typographic punctuation: their runs'
        // rises are measured for the whole line.
        let fallback = text(&[
            ("It\u{2019}s ", body),
            ("\u{201C}done\u{201D}", bold),
            (
                " \u{2014} the build passed \u{1F389} on the first try, and the caf\u{E9} reopened at noon.",
                body,
            ),
        ]);
        assert_kept_breaks_as_fresh(&engine, &fallback, None);
        assert_kept_breaks_as_fresh(&engine, &paragraph(spaced(body, 22.0), italic, code), None);
    }

    /// What is measured at a width lays out in as many lines at the
    /// measured size (the core sizes text views from `measure`).
    #[test]
    fn attachments_sit_by_vertical_align() {
        let engine = PangoTextEngine::new("sans-serif".into());
        // Also with a line height: its leading must not move the
        // attachment off the text's baseline.
        for style in [
            ResolvedTextStyle::default(),
            ResolvedTextStyle {
                font_size: Points(17.0),
                line_height: Points(26.0),
                ..Default::default()
            },
        ] {
            for height in [4.0, 20.0, 30.0] {
                for align in [
                    nsh_core::VerticalAlign::Baseline,
                    nsh_core::VerticalAlign::TextTop,
                    nsh_core::VerticalAlign::TextBottom,
                    nsh_core::VerticalAlign::Middle,
                ] {
                    let mut text = text(&[("Ax", style)]);
                    let mut alignments = nsh_core::AttachmentAlignments::default();
                    alignments.push(
                        &mut text,
                        nsh_core::Size::new(Points(10.0), Points(height)),
                        align,
                        style,
                    );
                    let a = text.attachments[0];
                    let font = engine.attachment_font(&engine.ltr, &text, &a);
                    let prepared = engine.prepare_aligned(&text, &alignments);
                    let layout = engine.layout(&prepared, engine.measure(&prepared, None));
                    let line = engine.lines(&layout).remove(0);
                    let top = engine.attachments(&layout)[0].expect("shown").y;
                    let expected = line.y + line.ascender - a.ascent(font, align);
                    assert!(
                        (top - expected).0.abs() < 0.01,
                        "{align:?} {height}: {top:?} {expected:?}"
                    );
                }
            }
        }
    }

    /// The paragraph's fixed line height is its root strut's, not the line
    /// height of a smaller inline span that happens to start the text.
    #[test]
    fn the_paragraph_line_height_is_the_root_struts() {
        let root = ResolvedTextStyle {
            font_size: Points(14.0),
            line_height: Points(22.75),
            ..Default::default()
        };
        let small = ResolvedTextStyle {
            font_size: Points(12.6),
            line_height: Points(20.475),
            ..Default::default()
        };
        let make = |first_small| {
            let mut t = if first_small {
                text(&[("`code`", small), (" 中文正文", root)])
            } else {
                text(&[("中文正文 ", root), ("`code`", small)])
            };
            t.paragraph_strut = Some(root);
            t
        };
        let engine = PangoTextEngine::new("sans-serif".into());
        let measure = |first_small| {
            let t = make(first_small);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, Some(Points(300.0)));
            let baseline = engine
                .first_baseline(&prepared, Points(300.0))
                .expect("a first line");
            (size.height.0, baseline.0)
        };
        let small_first = measure(true);
        let plain_first = measure(false);
        // Exactly the strut's height: measured heights are not rounded.
        assert!(
            (plain_first.0 - 22.75).abs() < 0.01,
            "height: plain first {plain_first:?}"
        );
        assert!(
            (small_first.0 - plain_first.0).abs() < 0.01,
            "height: small first {small_first:?}, plain first {plain_first:?}"
        );
        assert!(
            (small_first.1 - plain_first.1).abs() < 0.01,
            "baseline: small first {small_first:?}, plain first {plain_first:?}"
        );
        assert!(plain_first.0 >= 22.75, "{plain_first:?}");

        // Even when no root-sized glyph is present, the strut keeps the
        // smaller inline box from lowering the paragraph or moving its baseline.
        let only = |small_style| {
            let mut t = text(&[("`code`", if small_style { small } else { root })]);
            t.paragraph_strut = Some(root);
            t
        };
        let measure_only = |small_style| {
            let t = only(small_style);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, Some(Points(300.0)));
            let baseline = engine
                .first_baseline(&prepared, Points(300.0))
                .expect("a first line");
            (size.height.0, baseline.0)
        };
        let small_only = measure_only(true);
        let root_only = measure_only(false);
        assert!(
            (small_only.0 - root_only.0).abs() < 0.01,
            "height: small only {small_only:?}, root only {root_only:?}"
        );
        assert!(
            (small_only.1 - root_only.1).abs() < 0.01,
            "baseline: small only {small_only:?}, root only {root_only:?}"
        );
    }

    /// A text's first baseline (what `align-items: baseline` lines it up
    /// by) is where its first line is drawn, wrapped or not, also with a
    /// line height, and grows with the font.
    #[test]
    fn the_first_baseline_is_the_first_lines() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let at_of = |content: &str, style: ResolvedTextStyle, width: Option<f32>| {
            let t = text(&[(content, style)]);
            let prepared = engine.prepare(&t);
            let measured = engine.measure(&prepared, width.map(Points));
            let baseline = engine
                .first_baseline(&prepared, measured.width)
                .expect("a first line");
            let line = engine.lines(&engine.layout(&prepared, measured)).remove(0);
            (baseline.0, (line.y + line.ascender).0)
        };
        let at = |style, width| at_of("Chat with the world", style, width);
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let sized = |size: f32| ResolvedTextStyle {
            font_size: Points(size),
            ..Default::default()
        };
        let (small, drawn) = at(sized(12.0), None);
        assert!(near(small, drawn), "{small} {drawn}");
        let (wrapped, drawn) = at(sized(12.0), Some(30.0));
        assert!(
            near(wrapped, drawn) && near(wrapped, small),
            "{wrapped} {drawn}"
        );
        let spaced = ResolvedTextStyle {
            line_height: Points(26.0),
            ..sized(17.0)
        };
        let (baseline, drawn) = at(spaced, None);
        assert!(near(baseline, drawn), "{baseline} {drawn}");
        let (large, _) = at(sized(24.0), None);
        assert!(large > small, "{large} {small}");
        // A first line of only a break has no runs: its own baseline, not
        // the next line's.
        let (broken, drawn) = at_of("\nChat", sized(12.0), None);
        assert!(
            near(broken, drawn) && near(broken, small),
            "{broken} {drawn}"
        );
    }

    /// With a fixed `lineHeight`, an attachment taller than the line grows
    /// its own line instead of painting over its neighbours; a small one
    /// leaves the line as tall as the others.
    #[test]
    fn attachments_taller_than_the_line_height_grow_their_line() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            line_height: Points(20.0),
            ..Default::default()
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        for align in [
            nsh_core::VerticalAlign::Baseline,
            nsh_core::VerticalAlign::TextTop,
            nsh_core::VerticalAlign::TextBottom,
            nsh_core::VerticalAlign::Middle,
        ] {
            for height in [4.0, 28.0] {
                let mut t = text(&[("Ax\nAx", style)]);
                let mut alignments = nsh_core::AttachmentAlignments::default();
                alignments.push(
                    &mut t,
                    Size::new(Points(40.0), Points(height)),
                    align,
                    style,
                );
                t.push(" x\nAx", style);
                let prepared = engine.prepare_aligned(&t, &alignments);
                let layout = engine.layout(&prepared, engine.measure(&prepared, None));
                let lines = engine.lines(&layout);
                assert_eq!(lines.len(), 3);
                assert!(
                    near(lines[0].height.0, 20.0),
                    "{align:?} {height}: {lines:?}"
                );
                assert!(
                    near(lines[2].height.0, 20.0),
                    "{align:?} {height}: {lines:?}"
                );
                let line = &lines[1];
                if height < 20.0 {
                    assert!(near(line.height.0, 20.0), "{align:?} {height}: {line:?}");
                } else {
                    assert!(line.height.0 >= height, "{align:?} {height}: {line:?}");
                }
                let top = engine.attachments(&layout)[0].expect("shown").y.0;
                assert!(
                    top >= line.y.0 - 0.5 && top + height <= (line.y + line.height).0 + 0.5,
                    "{align:?} {height}: {top} {line:?}"
                );
            }
        }
    }

    #[test]
    fn layout_matches_measure() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let plain = ResolvedTextStyle {
            font_size: Points(15.0),
            ..Default::default()
        };
        let texts = [
            text(&[(
                "The quick brown fox jumps over the lazy dog, again and again.",
                plain,
            )]),
            text(&[
                (
                    "Spaced letters ",
                    ResolvedTextStyle {
                        letter_spacing: Points(1.3),
                        ..plain
                    },
                ),
                (
                    "and bold italic",
                    ResolvedTextStyle {
                        font_weight: 700,
                        italic: true,
                        ..plain
                    },
                ),
                (
                    " mixed with big text",
                    ResolvedTextStyle {
                        font_size: Points(31.0),
                        line_height: Points(40.0),
                        ..plain
                    },
                ),
            ]),
            text(&[(
                "中文排版测试：原生文本在引擎线程排版。日本語のテキスト 😀",
                plain,
            )]),
            text(&[(
                "First paragraph\nsecond one, a little longer\n\nthird",
                plain,
            )]),
        ];
        for t in &texts {
            let prepared = engine.prepare(t);
            let natural = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, natural);
            let paragraphs = t.text.split('\n').count();
            assert_eq!(
                engine.lines(&layout).len(),
                paragraphs,
                "{:?} unwrapped",
                t.text
            );
            for width in (40..400).step_by(7) {
                let size = engine.measure(&prepared, Some(Points(width as f32)));
                // The core rounds measurements up.
                let size = Size::new(size.width.ceil(), size.height.ceil());
                let measured_lines = {
                    let p = engine.prepare(t);
                    engine.configure(&p, Some(width as f32))
                };
                let lines = engine.lines(&engine.layout(&prepared, size));
                assert_eq!(lines.len(), measured_lines, "{:?} at {width}", t.text);
                let bottom = lines.last().map_or(0.0, |l| (l.y + l.height).0);
                assert!(
                    bottom <= size.height.0,
                    "{:?} at {width}: {bottom} > {size:?}",
                    t.text
                );
                // Lines may end in letter spacing past the box.
                let slack = from_pango(prepared.slack) + 0.01;
                for line in &lines {
                    assert!(
                        (line.x + line.width).0 <= size.width.0 + slack,
                        "{:?} at {width}: {line:?}",
                        t.text
                    );
                }
            }
        }
    }

    /// Glyphs of the text nodes under `node`.
    fn drawn_glyphs(node: &gsk::RenderNode) -> u32 {
        match node.node_type() {
            gsk::RenderNodeType::ContainerNode => {
                let c = node.clone().downcast::<gsk::ContainerNode>().unwrap();
                (0..c.n_children()).map(|i| drawn_glyphs(&c.child(i))).sum()
            }
            gsk::RenderNodeType::ShadowNode => {
                drawn_glyphs(&node.clone().downcast::<gsk::ShadowNode>().unwrap().child())
            }
            gsk::RenderNodeType::TextNode => node
                .clone()
                .downcast::<gsk::TextNode>()
                .unwrap()
                .num_glyphs(),
            _ => 0,
        }
    }

    /// A selectable text whose content changes ends its selection as a
    /// cleared one: no range, no watcher on the root, not focusable and
    /// not the focus (#2436).
    #[test]
    fn new_content_ends_the_selection_and_its_focus() {
        crate::gtk_test::run(|| {
            let engine = PangoTextEngine::new("sans-serif".into());
            let window = gtk::Window::new();
            let view = NshView::new(1, nsh_core::ViewKind::Text);
            window.set_child(Some(&view));
            window.present();
            let set_text = |s: &str| {
                let mut t = text(&[(s, ResolvedTextStyle::default())]);
                t.selectable = Some(true);
                let prepared = engine.prepare(&t);
                let size = engine.measure(&prepared, None);
                let layout = engine.layout(&prepared, size);
                let content =
                    Bounds::new(nsh_core::geometry::point(Points(0.0), Points(0.0)), size);
                set(&view, &Arc::new(t), &layout, content);
            };
            let selected = |view: &NshView| {
                let s = view_selection(view).unwrap();
                (
                    s.range.get(),
                    s.outside.borrow().is_some(),
                    view.is_focusable(),
                    view.is_focus(),
                )
            };
            set_text("hello world");
            select(&view, Some((0, 5)));
            assert_eq!(selected(&view), (Some((0, 5)), true, true, true));
            // The same content keeps it.
            set_text("hello world");
            assert_eq!(selected(&view), (Some((0, 5)), true, true, true));
            // Other content ends it, focus and watcher included.
            set_text("goodbye");
            assert_eq!(selected(&view), (None, false, false, false));
            // A later selection clears as any other.
            select(&view, Some((0, 4)));
            assert_eq!(selected(&view), (Some((0, 4)), true, true, true));
            select(&view, None);
            assert_eq!(selected(&view), (None, false, false, false));
            // One ended while the mouse drags it (its pane hid) ends the
            // drag, which would select again as the mouse moves on.
            view_selection(&view).unwrap().dragging.set(true);
            select(&view, Some((0, 4)));
            clear_selection(&view);
            assert_eq!(selected(&view), (None, false, false, false));
            assert!(!view_selection(&view).unwrap().dragging.get());
            window.destroy();
        });
    }

    /// `backgroundClip: "text"` paints the gradient inside the glyphs of a
    /// transparent text, and nothing of the box around them.
    #[test]
    fn background_clip_text_fills_only_the_glyphs() {
        crate::gtk_test::run(|| {
            let engine = PangoTextEngine::new("sans-serif".into());
            let window = gtk::Window::new();
            window.present();
            assert!(crate::gtk_test::wait_until(|| window.surface().is_some()));
            let view = NshView::new(1, nsh_core::ViewKind::Text);
            window.set_child(Some(&view));
            let style = ResolvedTextStyle {
                font_size: Points(40.0),
                color: nsh_core::Color(0),
                ..ResolvedTextStyle::default()
            };
            let t = text(&[("MW", style)]);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            // Room around the text, which must stay clear.
            let content = Bounds::new(nsh_core::geometry::point(Points(10.0), Points(10.0)), size);
            set(&view, &Arc::new(t), &layout, content);
            let (w, h) = (size.width.0 + 20.0, size.height.0 + 20.0);
            let draw = |clip: bool| {
                let mut s = nsh_core::Style::default();
                s.set(
                    "backgroundImage",
                    nsh_core::StyleValue::Str("linear-gradient(#00ff00, #00ff00)"),
                )
                .unwrap();
                if clip {
                    s.set("backgroundClip", nsh_core::StyleValue::Str("text"))
                        .unwrap();
                }
                {
                    let mut state = view.state_mut();
                    *state.style = s.view;
                    state.frame = crate::gtk_test::frame(0.0, 0.0, w, h);
                }
                let snapshot = gtk::Snapshot::new();
                view.draw(&snapshot);
                let renderer = gsk::CairoRenderer::new().upcast::<gsk::Renderer>();
                renderer.realize(window.surface().as_ref()).unwrap();
                let bounds = gtk::graphene::Rect::new(0.0, 0.0, w.ceil(), h.ceil());
                let texture = renderer.render_texture(snapshot.to_node().unwrap(), Some(&bounds));
                renderer.unrealize();
                let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
                downloader.set_format(gtk::gdk::MemoryFormat::R8g8b8a8Premultiplied);
                let (bytes, stride) = downloader.download_bytes();
                (
                    bytes.to_vec(),
                    stride,
                    texture.width() as usize,
                    texture.height() as usize,
                )
            };
            // Unclipped, the gradient fills the whole box.
            let (box_bytes, ..) = draw(false);
            assert_eq!(&box_bytes[..4], &[0, 255, 0, 255]);
            let (bytes, stride, tw, th) = draw(true);
            let px = |x: usize, y: usize| &bytes[y * stride + x * 4..][..4];
            // The box's corner, outside every glyph, is untouched.
            assert_eq!(px(0, 0), &[0, 0, 0, 0]);
            assert_eq!(px(tw - 1, th - 1), &[0, 0, 0, 0]);
            let mut green = 0;
            for y in 0..th {
                for x in 0..tw {
                    let [r, g, b, a] = <[u8; 4]>::try_from(px(x, y)).unwrap();
                    // Only the gradient's color shows, at the glyphs' coverage.
                    assert_eq!((r, b), (0, 0), "at {x},{y}");
                    assert_eq!(g, a, "at {x},{y}");
                    if a == 255 {
                        green += 1;
                    }
                }
            }
            // Solid glyph insides take the gradient's color.
            assert!(green > 50, "{green} glyph pixels");
            // And far from all of the box.
            assert!(green < tw * th / 2, "{green} of {}", tw * th);
            window.destroy();
        });
    }

    /// Nothing of a hidden run is drawn: not its color emoji, its
    /// decorations or its shadow.
    #[test]
    fn hidden_runs_draw_nothing() {
        crate::gtk_test::run(|| {
            let engine = PangoTextEngine::new("sans-serif".into());
            let plain = ResolvedTextStyle::default();
            let underlined = ResolvedTextStyle {
                decoration: nsh_core::TextDecoration {
                    underline: true,
                    line_through: false,
                },
                ..plain
            };
            let built = |hidden: bool| {
                let mut t = text(&[("ab ", plain)]);
                // As the core hides a span.
                let style = ResolvedTextStyle {
                    hidden,
                    color: if hidden {
                        Color::TRANSPARENT
                    } else {
                        plain.color
                    },
                    ..underlined
                };
                t.push("\u{1F389} cd", style);
                t.shadow = Some(nsh_core::TextShadow {
                    color: Color(0x0000_0080),
                    offset_x: Points(1.0),
                    offset_y: Points(1.0),
                    radius: Points(0.0),
                });
                let prepared = engine.prepare(&t);
                let size = engine.measure(&prepared, None);
                let layout = engine.layout(&prepared, size);
                let l = layout.downcast::<LinuxLayout>().unwrap();
                let content =
                    Bounds::new(nsh_core::geometry::point(Points(0.0), Points(0.0)), size);
                let node = build(&t, l, content).expect("a node");
                (drawn_glyphs(&node), node)
            };
            let (shown, _) = built(false);
            let (hidden, node) = built(true);
            // "ab " only, of "ab 🎉 cd".
            assert!(hidden > 0 && hidden < shown, "{hidden} of {shown}");
            assert_eq!(hidden, 3, "{node:?}");
        });
    }

    #[test]
    fn max_lines_and_attachments() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle::default();
        let mut t = text(&[("Before ", style)]);
        t.push_attachment(Size::new(Points(20.0), Points(30.0)), style);
        t.push(
            " after the attachment, and long enough to wrap a few times here.",
            style,
        );
        let prepared = engine.prepare(&t);
        let size = engine.measure(&prepared, Some(Points(120.0)));
        let layout = engine.layout(&prepared, size);
        let points = engine.attachments(&layout);
        assert_eq!(points.len(), 1);
        let at = points[0].expect("attachment shown");
        let (x, y) = (at.x.0, at.y.0);
        assert!(x > 0.0 && y >= 0.0, "{x}, {y}");
        let lines = engine.lines(&layout);
        assert!(lines[0].height.0 >= 30.0, "{:?}", lines[0]);

        t.max_lines = 2;
        t.ellipsize = EllipsizeMode::Tail;
        let prepared = engine.prepare(&t);
        let two = engine.measure(&prepared, Some(Points(120.0)));
        assert!(two.height < size.height);
        assert_eq!(engine.lines(&engine.layout(&prepared, two)).len(), 2);

        let mut t = text(&[("One\ntwo\nthree", style)]);
        t.max_lines = 2;
        t.ellipsize = EllipsizeMode::Tail;
        let prepared = engine.prepare(&t);
        let size = engine.measure(&prepared, Some(Points(200.0)));
        let layout = engine.layout(&prepared, size);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 2);
        // The second line ends with an ellipsis glyph run of its own.
        let l = layout.downcast::<LinuxLayout>().unwrap();
        assert!(!l.lines[1].runs.is_empty());
        // Measuring again (without the cut) still sees three paragraphs.
        assert_eq!(engine.measure(&prepared, None).height, {
            let p = engine.prepare(&t);
            engine.measure(&p, None).height
        });
    }

    /// Text cut at a line break ends with one ellipsis glyph and nothing
    /// after it, whatever ends or begins at the break: a run in a fallback
    /// font, or a span.
    #[test]
    fn an_ellipsis_at_a_line_break_is_not_split() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle::default();
        let small = ResolvedTextStyle {
            font_size: Points(9.0),
            ..style
        };
        let shape = |parts: &[(&str, ResolvedTextStyle)]| {
            let mut t = text(parts);
            t.max_lines = 1;
            t.ellipsize = EllipsizeMode::Tail;
            let prepared = engine.prepare(&t);
            // Cut, whole and cut again: the whole text's attributes are back
            // in between.
            let narrow = engine.measure(&prepared, Some(Points(300.0)));
            let _ = engine.layout(&prepared, narrow);
            assert_eq!(engine.measure(&prepared, Some(Points(300.0))), narrow);
            (narrow.width, prepared.layout.unknown_glyphs_count())
        };
        for (cut, whole) in [
            ("第一行\n第二行", "第一行…"),
            ("第一行\n\n第二行", "第一行…"),
            ("第一行\r\n第二行", "第一行…"),
            ("First\n第二行", "First…"),
            ("Hi 👋\nThere", "Hi 👋…"),
        ] {
            assert_eq!(shape(&[(cut, style)]), shape(&[(whole, style)]), "{cut:?}");
        }
        let whole = shape(&[("Title…", style)]);
        assert_eq!(shape(&[("Title\n", style), ("Body", small)]), whole);
        assert_eq!(shape(&[("Title\n", style), ("正文", small)]), whole);
    }

    /// An end ellipsis follows no whitespace (#4681): Pango ends a cut line
    /// where its measurement lands, after a space too ("for the catalogue
    /// ..."). The whitespace is dropped and the ellipsis comes up to the
    /// word, at every width, whichever way the text is aligned.
    #[test]
    fn an_end_ellipsis_follows_no_whitespace() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle::default();
        let source = "Cache layer for the catalogue service and the details of it";
        let (mut after_space, mut elsewhere) = (0, 0);
        for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
            for max_lines in [1, 2] {
                for half in 40..=500 {
                    let width = half as f32 / 2.0;
                    let mut t = text(&[(source, style)]);
                    t.max_lines = max_lines;
                    t.ellipsize = EllipsizeMode::Tail;
                    t.align = align;
                    let prepared = engine.prepare(&t);
                    let size = engine.measure(&prepared, Some(Points(width)));
                    let layout = engine.layout(&prepared, size);
                    let l = layout.downcast::<LinuxLayout>().unwrap();
                    let at = format!("{align:?}, {max_lines} lines, {width}pt");
                    // Where Pango alone ended the last line.
                    let pango_layout = &prepared.layout;
                    let text = pango_layout.text();
                    let mut iter = pango_layout.iter();
                    while iter.next_line() {}
                    let last = iter.line_readonly();
                    let cut = last.and_then(|line| {
                        line.runs()
                            .iter()
                            .find(|r| r.item().analysis().flags() & ANALYSIS_FLAG_IS_ELLIPSIS != 0)
                            .map(|r| r.item().offset() as usize)
                    });
                    let Some(cut) = cut else {
                        continue;
                    };
                    let spaced = text[..cut].ends_with(char::is_whitespace);
                    let line = l.lines.last().unwrap();
                    let runs = &l.runs[line.runs.clone()];
                    let ellipsis = runs.iter().position(|r| r.ellipsis).expect(&at);
                    let shown = runs
                        .iter()
                        .filter(|r| !r.ellipsis)
                        .flat_map(|r| r.glyphs.iter().map(|g| g.index))
                        .max();
                    if let Some(index) = shown {
                        let c = source.as_bytes()[index as usize] as char;
                        assert!(!c.is_whitespace(), "{at}: the ellipsis follows {c:?}");
                    }
                    // The ellipsis stands against the shown text.
                    if ellipsis > 0 {
                        let gap = runs[ellipsis].x - runs[ellipsis - 1].end;
                        assert!(gap.abs() < 0.01, "{at}: a gap of {gap}pt before it");
                    }
                    // The line holds what it shows.
                    assert!(
                        runs[ellipsis].end <= width + 0.5 && runs[0].x >= -0.01,
                        "{at}: runs {:?}",
                        runs.iter().map(|r| (r.x, r.end)).collect::<Vec<_>>()
                    );
                    if spaced {
                        after_space += 1;
                    } else {
                        elsewhere += 1;
                    }
                }
            }
        }
        assert!(
            after_space >= 20 && elsewhere >= 20,
            "{after_space} cuts after whitespace, {elsewhere} elsewhere: the widths prove nothing"
        );
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn registered_fonts_lay_out() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let data = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery/fonts/Pacifico-Regular.ttf"),
        )
        .expect("OFL font fixture");
        let data = data.as_slice();
        engine.register_font(data).expect("registered");
        let other = PangoTextEngine::new("sans-serif".into());
        let config = |engine: &PangoTextEngine| {
            let map: *mut pango::ffi::PangoFontMap = engine.font_map.to_glib_none().0;
            // SAFETY: these engines own live PangoFc font maps.
            unsafe { fontconfig::pango_fc_font_map_get_config(map.cast()) }
        };
        assert!(
            !config(&engine).is_null(),
            "app fonts must not mutate the global config"
        );
        assert_eq!(
            config(&engine),
            config(&other),
            "a new engine must reuse the app fonts' config, not load the system's again"
        );
        // Another list of files gets a config of its own; the one the
        // engines use is not changed.
        let shared = config(&engine);
        let file = font_file(data).unwrap();
        let more = app_font_config(&[file.clone(), file]).expect("built");
        assert_ne!(more.0, shared);
        assert_eq!(config(&engine), shared);
        assert_eq!(config(&other), shared);
        assert!(engine.register_font(b"not a font").is_err());
        let style = ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new("Pacifico")),
            ..Default::default()
        };
        let t = text(&[("Custom fonts", style)]);
        let prepared = engine.prepare(&t);
        let layout = engine.layout(&prepared, engine.measure(&prepared, None));
        let l = layout.downcast::<LinuxLayout>().unwrap();
        assert!(
            l.runs[0].font.desc.starts_with("Pacifico"),
            "{}",
            l.runs[0].font.desc
        );
    }

    /// Fontconfig rules like these make a description of the CJK face the
    /// text was shaped in resolve to a Latin one; the main thread must draw
    /// with the shaped face's file anyway (#3583). Runs itself in a child
    /// process, as the rules must be in place before Fontconfig starts.
    #[test]
    fn the_main_thread_draws_with_the_shaped_face() {
        const RULES: &str = r#"<?xml version="1.0"?><fontconfig>
<include ignore_missing="yes">/etc/fonts/fonts.conf</include>
<match target="pattern"><test name="family"><string>sans-serif</string></test>
<edit name="family" mode="prepend" binding="strong"><string>Noto Sans CJK SC</string><string>Noto Sans</string></edit></match>
<match target="pattern"><test name="lang" compare="contains"><string>en</string></test>
<test name="family" compare="contains"><string>Noto Sans CJK</string></test>
<edit name="family" mode="prepend" binding="strong"><string>Noto Sans</string></edit></match>
</fontconfig>"#;
        if std::env::var_os("NSH_TEST_FONT_RULES").is_none() {
            let dir = std::env::temp_dir().join(format!("nsh-3583-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let conf = dir.join("fonts.conf");
            std::fs::write(&conf, RULES).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "text::tests::the_main_thread_draws_with_the_shaped_face",
                ])
                .args(["--nocapture", "--test-threads=1"])
                .env("NSH_TEST_FONT_RULES", "1")
                .env("FONTCONFIG_FILE", &conf)
                .env("LC_ALL", "en_US.UTF-8")
                .env("LANGUAGE", "en_US")
                .status()
                .unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.success());
            return;
        }
        let engine = PangoTextEngine::new("sans-serif".into());
        let t = text(&[("中文", ResolvedTextStyle::default())]);
        let prepared = engine.prepare(&t);
        let layout = engine.layout(&prepared, engine.measure(&prepared, None));
        let l = layout.downcast::<LinuxLayout>().unwrap();
        let desc = &l.runs[0].font.desc;
        if !desc.starts_with("Noto Sans CJK") {
            eprintln!("skipped: Noto Sans CJK is not installed ({desc})");
            return;
        }
        let (_, shaped) = desc.split_once('\n').expect("the shaped face's file");
        let drawn = main_font(desc).expect("a font");
        assert_eq!(font_file_of(&drawn).as_deref(), Some(shaped));
    }

    /// A color emoji is drawn at the size it was laid out at, not at its
    /// bitmap strike's (109px for Noto Color Emoji): the main thread's
    /// single-file font map keeps Fontconfig's bitmap scaling.
    #[test]
    fn color_emoji_are_drawn_at_the_laid_out_size() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle::default();
        let size = style.font_size.0;
        let t = text(&[("\u{1F4A1}", style)]);
        let prepared = engine.prepare(&t);
        let layout = engine.layout(&prepared, engine.measure(&prepared, None));
        let l = layout.downcast::<LinuxLayout>().unwrap();
        let run = &l.runs[0];
        if !run.font.desc.contains('\n') {
            eprintln!("skipped: no font file for {}", run.font.desc);
            return;
        }
        let drawn = main_font(&run.font.desc).expect("a font");
        let (ink, _) = drawn.glyph_extents(run.glyphs[0].id);
        let height = from_pango(ink.height());
        assert!(
            height > 0.0 && height < size * 2.0,
            "{} drawn {height}pt tall at {size}pt",
            run.font.desc
        );
    }

    #[test]
    fn single_file_font_map_decision() {
        assert!(!should_use_single_file_map("", None));
        assert!(!should_use_single_file_map(
            "",
            Some("/usr/share/fonts/Inter-Regular.ttf")
        ));
        assert!(!should_use_single_file_map(
            "/usr/share/fonts/Inter-Regular.ttf",
            Some("/usr/share/fonts/Inter-Regular.ttf"),
        ));
        assert!(should_use_single_file_map(
            "/usr/share/fonts/NotoSansCJK-Regular.ttc",
            Some("/usr/share/fonts/NotoSans-Regular.ttf"),
        ));
        assert!(should_use_single_file_map("/tmp/custom-app-font.ttf", None,));
    }

    #[test]
    fn system_fonts_reuse_default_font_map_without_single_file_fallback() {
        MAIN_FONTS.with_borrow_mut(|fonts| *fonts = None);
        let engine = PangoTextEngine::new("sans-serif".into());
        let styles = [
            ResolvedTextStyle {
                font_size: Points(14.0),
                font_weight: 400,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(14.0),
                font_weight: 700,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(13.0),
                font_family: Some(nsh_core::FontFamily::new("monospace")),
                ..Default::default()
            },
        ];
        let mut resolved_files = Vec::new();
        for style in styles {
            let t = text(&[("Hello 123", style)]);
            let prepared = engine.prepare(&t);
            let layout = engine.layout(&prepared, engine.measure(&prepared, None));
            let l = layout.downcast::<LinuxLayout>().unwrap();
            let desc = &l.runs[0].font.desc;
            let (_, expected_file) = desc.split_once('\n').expect("system font file path");
            let drawn = main_font(desc).expect("a font");
            assert_eq!(font_file_of(&drawn).as_deref(), Some(expected_file));
            resolved_files.push((desc.clone(), expected_file.to_owned()));
        }
        assert_eq!(
            MAIN_FONTS.with_borrow(|f| f.as_ref().map_or(0, |m| m.files_contexts.len())),
            0,
            "matching system fonts must not create per-file FcConfig/PangoCairoFontMap instances"
        );

        // When the description resolves to a different file on the default map,
        // `main_font` falls back to `single_file_font_map` to honor the shaped file.
        if let Some((sans_file, mono_desc)) = resolved_files
            .first()
            .zip(resolved_files.last())
            .filter(|(a, b)| a.1 != b.1)
            .map(|(a, b)| (a.1.as_str(), b.0.split_once('\n').unwrap().0))
        {
            let mismatched: Arc<str> = format!("{mono_desc}\n{sans_file}").into();
            let drawn = main_font(&mismatched).expect("fallback font");
            assert_eq!(font_file_of(&drawn).as_deref(), Some(sans_file));
            assert!(
                MAIN_FONTS.with_borrow(|f| {
                    f.as_ref()
                        .is_some_and(|m| m.files_contexts.contains_key(sans_file))
                }),
                "mismatched file must populate the single-file font map fallback cache"
            );
        }
        MAIN_FONTS.with_borrow_mut(|fonts| *fonts = None);
    }

    /// Preparing a paragraph takes time by its length, also with several
    /// fonts in it.
    #[test]
    #[ignore = "micro-benchmark; run with --ignored --nocapture"]
    fn bench_prepare_mixed_paragraph() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            ..Default::default()
        };
        for (name, piece) in [
            (
                "Chinese and Latin",
                "\u{65b0}\u{7248} NSH \u{652f}\u{6301} Linux \u{548c} Windows\u{ff0c}",
            ),
            ("Latin", "The new version starts faster. "),
        ] {
            for chars in [500, 1000, 2000, 4000] {
                let s: String = piece.chars().cycle().take(chars).collect();
                let whole = text(&[(&s, style)]);
                let mut times: Vec<_> = (0..15)
                    .map(|_| {
                        let start = std::time::Instant::now();
                        std::hint::black_box(engine.prepare(&whole));
                        start.elapsed()
                    })
                    .collect();
                times.sort_unstable();
                println!("{name}, {chars} characters: {:?}", times[7]);
            }
        }
    }

    /// The lines of a long paragraph of many spans, whose line heights and
    /// rises go into a list made anew ([`REBUILT_ATTRS`]), are as each is
    /// alone: fallback fonts, shifted runs, attachments and runs in visual
    /// order (right-to-left text) among them.
    #[test]
    fn lines_of_many_spans_are_as_each_alone() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let mut seed = 0x9e37_79b9_u32;
        let mut pick = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        let words = [
            "let ",
            "value",
            "\u{65b0}\u{7248} ",
            "NSH\u{652f}",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd} ",
            "\u{645}\u{631}\u{62d}\u{628}\u{627} x",
            "\u{1f389}",
        ];
        for line_heights in [[0.0, 0.0], [22.0, 22.0], [22.0, 0.0]] {
            let strut = ResolvedTextStyle {
                font_size: Points(14.0),
                line_height: Points(line_heights[0]),
                ..Default::default()
            };
            let empty = || AttributedText {
                paragraph_strut: Some(strut),
                writing_direction: Some(false),
                ..Default::default()
            };
            let mut whole = empty();
            let mut alone = Vec::new();
            for i in 0..120 {
                if i > 0 {
                    whole.push("\n", strut);
                }
                let mut line = empty();
                for _ in 0..1 + pick(8) {
                    let style = ResolvedTextStyle {
                        font_size: Points([14.0, 12.0, 18.0][pick(3)]),
                        font_weight: [400, 700][pick(2)],
                        line_height: Points(line_heights[pick(2)]),
                        baseline_shift: Points([0.0, 0.0, 0.0, 4.0, -3.0][pick(5)]),
                        ..strut
                    };
                    if pick(6) == 0 {
                        let size =
                            nsh_core::geometry::size(Points(20.0), Points(8.0 + pick(30) as f32));
                        whole.push_attachment(size, style);
                        line.push_attachment(size, style);
                    } else {
                        let word = words[pick(words.len())];
                        whole.push(word, style);
                        line.push(word, style);
                    }
                }
                alone.push(line);
            }
            assert!(whole.spans.len() > REBUILT_ATTRS);
            let boxes = |t: &AttributedText| {
                let prepared = engine.prepare(t);
                let layout = engine.layout(&prepared, engine.measure(&prepared, None));
                let layout = layout.downcast::<LinuxLayout>().unwrap();
                let of = |l: &Line| (l.info.height.0, l.baseline - l.info.y.0);
                layout.lines.iter().map(of).collect::<Vec<_>>()
            };
            let lines = boxes(&whole);
            assert_eq!(lines.len(), alone.len());
            for (i, (line, text)) in lines.iter().zip(&alone).enumerate() {
                let one = boxes(text)[0];
                assert!(
                    (line.0 - one.0).abs() < 0.01 && (line.1 - one.1).abs() < 0.01,
                    "line {i} of {line_heights:?}: {line:?}, alone {one:?}: {:?}",
                    text.text
                );
            }
        }
    }

    /// Preparing and measuring a paragraph of many spans, as highlighted
    /// code and rich Markdown make them, takes time by their number.
    #[test]
    #[ignore = "micro-benchmark; run with --ignored --nocapture"]
    fn bench_prepare_many_spans() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            ..Default::default()
        };
        let bold = ResolvedTextStyle {
            font_weight: 700,
            ..style
        };
        let fixed = |s| ResolvedTextStyle {
            line_height: Points(22.0),
            ..s
        };
        let raised = ResolvedTextStyle {
            baseline_shift: Points(4.0),
            ..style
        };
        let latin = ["let ", "value "];
        let mixed = ["\u{65b0}\u{7248} NSH ", "\u{652f}\u{6301} "];
        for (name, parts, styles) in [
            ("Latin", latin, [style, bold]),
            ("Latin, lineHeight", latin, [fixed(style), fixed(bold)]),
            ("Latin, baselineShift", latin, [style, raised]),
            ("Chinese and Latin", mixed, [style, bold]),
            (
                "Chinese and Latin, lineHeight",
                mixed,
                [fixed(style), fixed(bold)],
            ),
        ] {
            for spans in [1, 10, 100, 500, 1000, 2000] {
                let pieces: Vec<_> = (0..spans).map(|i| (parts[i % 2], styles[i % 2])).collect();
                let whole = text(&pieces);
                let mut times: Vec<_> = (0..15)
                    .map(|_| {
                        let start = std::time::Instant::now();
                        std::hint::black_box(engine.measure(&engine.prepare(&whole), None));
                        start.elapsed()
                    })
                    .collect();
                times.sort_unstable();
                println!("{name}, {spans} spans: {:?}", times[7]);
            }
        }
    }

    #[test]
    #[ignore = "micro-benchmark; run with --ignored --nocapture"]
    fn bench_main_font_lookup() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let styles = [
            ResolvedTextStyle {
                font_size: Points(14.0),
                font_weight: 400,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(14.0),
                font_weight: 500,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(14.0),
                font_weight: 600,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(14.0),
                font_weight: 700,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(16.0),
                font_weight: 300,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(14.0),
                font_weight: 400,
                italic: true,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(18.0),
                font_weight: 700,
                italic: true,
                ..Default::default()
            },
            ResolvedTextStyle {
                font_size: Points(13.0),
                font_family: Some(nsh_core::FontFamily::new("monospace")),
                ..Default::default()
            },
        ];
        let descs: Vec<Arc<str>> = styles
            .into_iter()
            .map(|style| {
                let t = text(&[("The quick brown fox 0123456789", style)]);
                let prepared = engine.prepare(&t);
                let layout = engine.layout(&prepared, engine.measure(&prepared, None));
                layout.downcast::<LinuxLayout>().unwrap().runs[0]
                    .font
                    .desc
                    .clone()
            })
            .collect();

        const ITERS: u32 = 10;

        // Before: always build a per-file single_file_font_map for every distinct font file.
        let before_start = std::time::Instant::now();
        let mut before_maps = 0usize;
        for _ in 0..ITERS {
            let mut per_file: FxHashMap<&str, Option<pango::Context>> = FxHashMap::default();
            for desc in &descs {
                let (d, file) = desc.split_once('\n').unwrap_or((desc, ""));
                let fd = pango::FontDescription::from_string(d);
                let ctx = per_file.entry(file).or_insert_with(|| {
                    single_file_font_map(file).map(|m| context(&m, font_rendering(), true))
                });
                let font = ctx.as_ref().and_then(|c| c.font_map()?.load_font(c, &fd));
                assert!(font.is_some());
            }
            before_maps = per_file.len();
        }
        let before_ms = before_start.elapsed().as_secs_f64() * 1000.0 / f64::from(ITERS);

        // After: `main_font` checks the default font map first and reuses it on match.
        let after_start = std::time::Instant::now();
        let mut after_maps = 0usize;
        for _ in 0..ITERS {
            MAIN_FONTS.with_borrow_mut(|fonts| *fonts = None);
            for desc in &descs {
                assert!(main_font(desc).is_some());
            }
            after_maps =
                MAIN_FONTS.with_borrow(|f| f.as_ref().map_or(0, |m| m.files_contexts.len()));
        }
        let after_ms = after_start.elapsed().as_secs_f64() * 1000.0 / f64::from(ITERS);
        MAIN_FONTS.with_borrow_mut(|fonts| *fonts = None);

        eprintln!(
            "bench_main_font_lookup ({} styles): before={before_ms:.2} ms ({before_maps} single-file maps), after={after_ms:.2} ms ({after_maps} single-file maps)",
            descs.len()
        );
    }

    #[test]
    fn separators() {
        assert_eq!(separator_len("\r\nb"), 2);
        assert_eq!(separator_len("\nb"), 1);
        assert_eq!(separator_len("\r"), 1);
        assert_eq!(separator_len("\u{2029}b"), 3);
        assert_eq!(separator_len("b\n"), 0);
        assert_eq!(separator_len(""), 0);
    }

    #[test]
    fn weights() {
        assert_eq!(weight(100), pango::Weight::Thin);
        assert_eq!(weight(400), pango::Weight::Normal);
        assert_eq!(weight(450), pango::Weight::Medium);
        assert_eq!(weight(700), pango::Weight::Bold);
        assert_eq!(weight(900), pango::Weight::Heavy);
    }

    #[test]
    fn spans_by_offset() {
        let style = ResolvedTextStyle::default();
        let spans = [
            TextSpan {
                start: 0,
                end: 2,
                style,
            },
            TextSpan {
                start: 2,
                end: 5,
                style,
            },
        ];
        assert_eq!(span_at(&spans, 0), 0);
        assert_eq!(span_at(&spans, 1), 0);
        assert_eq!(span_at(&spans, 2), 1);
        assert_eq!(span_at(&spans, 4), 1);
        assert_eq!(span_at(&spans, 9), 1);
        assert_eq!(span_at(&[], 3), 0);
    }

    /// Cap and x heights are plausible: from the font's OS/2 table, or the
    /// estimate for fonts without one (which depends on the machine's
    /// default font, so either is accepted).
    #[test]
    fn cap_and_x_heights() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle {
            font_size: Points(20.0),
            ..Default::default()
        };
        let t = text(&[("Hx", style)]);
        let prepared = engine.prepare(&t);
        let size = engine.measure(&prepared, None);
        let lines = engine.lines(&engine.layout(&prepared, size));
        let (cap, x) = (lines[0].cap_height.0, lines[0].x_height.0);
        assert!(cap > 11.0 && cap < 16.0 && x > 8.0 && x < cap, "{cap} {x}");
    }

    #[test]
    fn word_and_paragraph_units() {
        let s = "Hello, don't stop\n中文字 next  end";
        assert_eq!(unit_at(s, 1, Unit::Word), (0, 5));
        assert_eq!(unit_at(s, 5, Unit::Word), (5, 6));
        // Apostrophes inside a word belong to it.
        assert_eq!(unit_at(s, 8, Unit::Word), (7, 12));
        assert_eq!(unit_at(s, 18, Unit::Word), (18, 21));
        // Runs of spaces are a unit.
        assert_eq!(unit_at(s, 27, Unit::Word), (26, 28));
        assert_eq!(unit_at(s, 3, Unit::Paragraph), (0, 17));
        assert_eq!(unit_at(s, 20, Unit::Paragraph), (18, 31));
        assert_eq!(unit_at(s, 99, Unit::Word), (28, 31));
        assert_eq!(unit_at("", 0, Unit::Word), (0, 0));
        // Surrogate pairs count two units.
        assert_eq!(unit_at("a😀b c", 3, Unit::Word), (3, 4));
    }

    #[test]
    fn extending_by_units() {
        let s = "one two three";
        assert_eq!(extend(s, (5, 5), 2, Unit::Char), (2, 5));
        assert_eq!(extend(s, (5, 5), 9, Unit::Char), (5, 9));
        // From "two": forward to the end of "three", back to "one".
        assert_eq!(extend(s, (4, 7), 10, Unit::Word), (4, 13));
        assert_eq!(extend(s, (4, 7), 1, Unit::Word), (0, 7));
        // A caret at a word's end stays in it.
        assert_eq!(extend(s, (0, 3), 7, Unit::Word), (0, 7));
    }

    #[test]
    fn span_backgrounds_box_each_line() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            ..Default::default()
        };
        let code = ResolvedTextStyle {
            font_size: Points(13.0),
            background: Some(nsh_core::TextBackground {
                color: nsh_core::Color(0xeeee_eeff),
                radius: Points(4.0),
                node: 4,
                top: Default::default(),
                bottom: Default::default(),
            }),
            ..style
        };
        let t = text(&[("Run ", style), ("cargo test --all", code), (" now", style)]);
        let boxes = |width: Option<f32>| {
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, width.map(Points));
            let layout = engine.layout(&prepared, size);
            let l = layout.downcast::<LinuxLayout>().unwrap();
            let mut rects = Vec::new();
            l.background_rects(&t, |x, y, w, h, r, _| rects.push((x, y, w, h, r)));
            (size, rects)
        };
        let (size, rects) = boxes(None);
        assert_eq!(rects.len(), 1, "{rects:?}");
        let (x, y, w, h, r) = rects[0];
        assert!(
            x > 0.0 && x + w < size.width.0 && y >= 0.0 && h <= size.height.0,
            "{rects:?}"
        );
        assert_eq!(r, 4.0);
        // Wrapped: a box on each line the span reaches.
        let (_, rects) = boxes(Some(w * 0.7));
        assert!(rects.len() >= 2, "{rects:?}");
        assert!(rects[1].1 > rects[0].1);
    }

    /// The text after a tab is drawn at the tab's stop, every 8 spaces, on
    /// each line and whichever way the text is aligned.
    #[test]
    fn text_is_drawn_at_its_tab_stops() {
        /// Where the glyphs of the text nodes under `node` start.
        fn starts(node: &gsk::RenderNode, out: &mut Vec<f32>) {
            if let Some(c) = node.downcast_ref::<gsk::ContainerNode>() {
                (0..c.n_children()).for_each(|i| starts(&c.child(i), out));
            } else if let Some(t) = node.downcast_ref::<gsk::TextNode>() {
                let mut x = t.offset().x();
                for g in t.glyphs() {
                    out.push(x);
                    x += from_pango(g.geometry().width());
                }
            }
        }
        crate::gtk_test::run(|| {
            let engine = PangoTextEngine::new("sans-serif".into());
            let style = ResolvedTextStyle::default();
            let draw = |source: &str, align: TextAlign, width: f32| {
                let mut t = text(&[(source, style)]);
                t.align = align;
                let prepared = engine.prepare(&t);
                engine.measure(&prepared, Some(Points(width)));
                let size = Size::new(Points(width), Points(100.0));
                let layout = engine.layout(&prepared, size);
                let l = layout.downcast::<LinuxLayout>().unwrap();
                let content =
                    Bounds::new(nsh_core::geometry::point(Points(0.0), Points(0.0)), size);
                let mut drawn = Vec::new();
                starts(&build(&t, l, content).unwrap(), &mut drawn);
                // Where the caret stands before each letter: the glyphs are
                // drawn there.
                let mut laid_out = Vec::new();
                for run in &l.runs {
                    let mut x = run.x;
                    for g in &run.glyphs {
                        if g.id != GLYPH_EMPTY {
                            laid_out.push(x);
                        }
                        x += from_pango(g.width);
                    }
                }
                assert_eq!(drawn.len(), laid_out.len(), "{source:?}");
                for (a, b) in drawn.iter().zip(&laid_out) {
                    assert!(
                        (a - b).abs() <= 0.51,
                        "{source:?} {align:?}: drawn at {drawn:?}, laid out at {laid_out:?}"
                    );
                }
                // The caret, a click and the highlight of each tab agree.
                let mut clusters = Vec::new();
                for line in &l.lines {
                    l.line_clusters(line, &mut clusters);
                    LinuxLayout::set_ends(line, &mut clusters);
                    let tab = u16::from(b'\t');
                    let units: Vec<u16> = source.encode_utf16().collect();
                    // (One a line breaks after has no width, as a space.)
                    for c in clusters
                        .iter()
                        .filter(|c| units[c.start as usize] == tab && c.end < line.info.end)
                    {
                        assert!(c.x1 > c.x0, "{source:?}: a tab without a width");
                        let y = line.info.y.0 + 2.0;
                        let near_left = l.hit_test(c.x0 + (c.x1 - c.x0) * 0.2, y);
                        assert_eq!(near_left.offset, c.left_offset(), "{source:?}");
                        let mut rects = Vec::new();
                        l.range_rects(c.start..c.end, &mut rects);
                        assert_eq!(rects.len(), 1, "{source:?}");
                        let (x, w) = (rects[0].origin.x.0, rects[0].size.width.0);
                        assert!((x - c.x0).abs() < 0.01 && (x + w - c.x1).abs() < 0.01);
                    }
                }
                drawn
            };
            // Over many spaces: a measured width is a whole number of pixels.
            let wide = format!("a{}a", " ".repeat(80));
            let width = |source| engine.measure(&engine.prepare(&text(&[(source, style)])), None);
            let space = (width(&wide).width - width("aa").width) / 80.0;
            let xs = draw("a\tb\tcc\td", TextAlign::Left, 400.0);
            for (n, x) in [xs[1], xs[2], xs[4]].into_iter().enumerate() {
                let stop = (n + 1) as f32 * 8.0 * space.0;
                assert!((x - stop).abs() < 8.0, "{x} is not at {stop}");
            }
            draw("\ta\t\tb", TextAlign::Left, 400.0);
            draw("aa\tbb cc\tdd ee\tff", TextAlign::Left, 70.0);
            draw("א\tב\tגג", TextAlign::Auto, 200.0);
            for align in [TextAlign::Center, TextAlign::Right] {
                draw("a\tb\tcc\td", align, 200.0);
            }
        });
    }

    #[test]
    fn carets_and_highlights() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            ..Default::default()
        };
        let t = text(&[("First line here\nsecond", style)]);
        let prepared = engine.prepare(&t);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let l = layout.downcast::<LinuxLayout>().unwrap();
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.hit_test(-5.0, 2.0).offset, 0);
        // Past the end of a line that ends in a break: before the break.
        let end = l.hit_test(size.width.0 + 20.0, 2.0);
        assert_eq!(end, TextPosition::new(15, Affinity::Downstream));
        // Below the text: the last line.
        let last = l.hit_test(size.width.0 + 20.0, size.height.0 + 50.0);
        assert_eq!(last.offset, 22);
        let mid = l.hit_test((size.width / 2.0).0, 2.0).offset;
        assert!(mid > 3 && mid < 12, "{mid}");
        // Nearest glyph edge: just right of a glyph's start is before it.
        let mut clusters = Vec::new();
        l.line_clusters(&l.lines[0], &mut clusters);
        let c = clusters[2];
        let (gx, w) = (c.x0, c.x1 - c.x0);
        assert_eq!(l.hit_test(gx + w * 0.2, 2.0).offset, c.start);
        assert_eq!(l.hit_test(gx + w * 0.8, 2.0).offset, c.start + 1);

        let mut rects = Vec::new();
        l.range_rects(6..19, &mut rects);
        // "line here" on the first line, "sec" on the second.
        assert_eq!(rects.len(), 2, "{rects:?}");
        assert!(rects[0].origin.x.0 > 0.0 && rects[0].origin.y.0 == 0.0);
        assert_eq!(rects[1].origin.x.0, 0.0);
        assert!(rects[1].origin.y.0 >= rects[0].size.height.0);

        let mut rtl = text(&[("שלום עולם", style)]);
        rtl.rtl = true;
        let prepared = engine.prepare(&rtl);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let l = layout.downcast::<LinuxLayout>().unwrap();
        // Right to left: the right edge is the start.
        assert_eq!(l.hit_test(size.width.0 + 5.0, 2.0).offset, 0);
        assert_eq!(l.hit_test(-5.0, 2.0).offset, 9);
    }

    /// `verticalAlign` on a span (`baseline_shift`): its glyphs, background
    /// and decorations are that far up, and its line grows where it
    /// reaches past the line's other text (with a fixed `lineHeight`, past
    /// that), as on the other platforms.
    #[test]
    fn a_shifted_run_moves_and_its_line_holds_it() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let background = nsh_core::TextBackground {
            color: nsh_core::Color(0xeeee_eeff),
            radius: Points(0.0),
            node: 4,
            top: Default::default(),
            bottom: Default::default(),
        };
        let shifted = |sup: &str, shift: f32, line_height: f32| {
            let base = ResolvedTextStyle {
                font_size: Points(14.0),
                line_height: Points(line_height),
                ..Default::default()
            };
            let small = ResolvedTextStyle {
                font_size: Points(10.0),
                baseline_shift: Points(shift),
                background: Some(background),
                ..base
            };
            text(&[("x", base), (sup, small), ("y", base)])
        };
        // The line's height and baseline, how far above it each run is, and
        // the background's top and bottom below the shifted baseline.
        let laid_out = |t: &AttributedText, width: Option<f32>| {
            let prepared = engine.prepare(t);
            // At another width first: lines broken from kept glyphs agree.
            for width in [Some(300.0), Some(200.0), width] {
                engine.measure(&prepared, width.map(Points));
            }
            let size = engine.measure(&prepared, width.map(Points));
            let layout = engine.layout(&prepared, size);
            let l = layout.downcast::<LinuxLayout>().unwrap();
            let last = l.lines.last().unwrap();
            let bottom = (last.info.y + last.info.height).0;
            assert!((bottom - size.height.0).abs() < 0.01, "{bottom} {size:?}");
            let line = &l.lines[0];
            let runs = &l.runs[line.runs.clone()];
            let ups: Vec<f32> = runs.iter().map(|r| line.baseline - r.baseline).collect();
            let mut rects = Vec::new();
            l.background_rects(t, |_, y, _, h, _, _| rects.push((y, h)));
            let extents = runs[1].font.extents;
            assert!(
                (rects[0].0 - (runs[1].baseline - extents.0)).abs() < 0.01
                    && (rects[0].1 - extents.0 - extents.1).abs() < 0.01,
                "{rects:?}"
            );
            (line.info.height.0, line.baseline, ups)
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.02;
        let at = |shift, line_height| laid_out(&shifted("2", shift, line_height), None);

        let (flat, flat_base, ups) = at(0.0, 0.0);
        assert_eq!(ups, [0.0, 0.0, 0.0]);
        // A small shift stays within the 14 pt text's line.
        let (height, base, ups) = at(2.0, 0.0);
        assert!(
            near(height, flat) && near(base, flat_base),
            "{height} {flat}"
        );
        assert!(
            near(ups[0], 0.0) && near(ups[1], 2.0) && near(ups[2], 0.0),
            "{ups:?}"
        );
        // Past it, the line grows above or below by as much as it reaches.
        let (height, base, ups) = at(12.0, 0.0);
        assert!(near(height - flat, base - flat_base), "{height} {base}");
        assert!(
            base > flat_base + 7.0 && near(ups[1], 12.0),
            "{base} {ups:?}"
        );
        let (taller, ..) = at(17.0, 0.0);
        assert!(near(taller, height + 5.0), "{taller} {height}");
        let (height, base, ups) = at(-9.0, 0.0);
        assert!(
            height > flat + 5.0 && near(base, flat_base),
            "{height} {base}"
        );
        assert!(near(ups[1], -9.0), "{ups:?}");

        // A fixed line height holds what fits, and grows for what does not.
        let (_, fixed_base, _) = at(0.0, 24.0);
        for shift in [4.0, -3.0] {
            let (height, base, ups) = at(shift, 24.0);
            assert!(
                near(height, 24.0) && near(base, fixed_base),
                "{height} {base}"
            );
            assert!(near(ups[1], shift), "{ups:?}");
        }
        assert!(at(20.0, 24.0).0 > 28.0 && at(-12.0, 24.0).0 > 28.0);

        // A fallback font takes the same box, a wrapped line without the
        // span is as tall as ever, and a line of shifted text alone keeps
        // the fixed line height.
        let latin = laid_out(&shifted("2", 12.0, 0.0), None);
        let cjk = laid_out(&shifted("中", 12.0, 0.0), None);
        assert!(
            near(latin.0, cjk.0) && near(latin.1, cjk.1),
            "{latin:?} {cjk:?}"
        );
        let mut t = shifted("2", 12.0, 0.0);
        t.push(" and more words", t.spans[0].style);
        let prepared = engine.prepare(&t);
        for width in [300.0, 60.0] {
            let size = engine.measure(&prepared, Some(Points(width)));
            let lines = engine.lines(&engine.layout(&prepared, size));
            assert!(near(lines[0].height.0, latin.0), "{lines:?}");
            assert_eq!(lines.len() > 1, width < 100.0);
            for line in &lines[1..] {
                assert!(near(line.height.0, flat), "{lines:?}");
            }
        }
        let mut alone = AttributedText::default();
        alone.push("2", shifted("2", 4.0, 24.0).spans[1].style);
        let height = engine.measure(&engine.prepare(&alone), None).height;
        assert!(near(height.0, 24.0), "{height:?}");
    }

    #[test]
    fn wrapped_lines_keep_their_end() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            ..Default::default()
        };
        let t = text(&[("alpha beta gamma delta epsilon", style)]);
        let prepared = engine.prepare(&t);
        let size = engine.measure(&prepared, Some(Points(90.0)));
        let layout = engine.layout(&prepared, size);
        let l = layout.downcast::<LinuxLayout>().unwrap();
        assert!(l.lines.len() >= 2, "{}", l.lines.len());
        let end = l.lines[0].info.end;
        assert_eq!(l.lines[1].info.start, end);
        // Past the end of a wrapped line: its end, on that line.
        let p = l.hit_test(size.width.0 + 20.0, 2.0);
        assert_eq!(p, TextPosition::new(end, Affinity::Upstream));
        let upstream = l.caret_rect(p).unwrap();
        let downstream = l
            .caret_rect(TextPosition::new(end, Affinity::Downstream))
            .unwrap();
        assert_eq!(upstream.origin.y, l.lines[0].info.y);
        assert_eq!(upstream.size.height, l.lines[0].info.height);
        assert_eq!(upstream.size.width, Points(0.0));
        assert_eq!(downstream.origin.y, l.lines[1].info.y);
        assert!(upstream.origin.x.0 > downstream.origin.x.0);
        // The start of the next line is downstream.
        let next = l.hit_test(-5.0, l.lines[1].info.y.0 + 2.0);
        assert_eq!(next, TextPosition::new(end, Affinity::Downstream));

        // A range going on past a line takes it through its end, and
        // appends to what `out` holds.
        let mut rects = vec![Bounds::new(
            nsh_core::geometry::point(Points(-1.0), Points(-1.0)),
            nsh_core::geometry::size(Points(1.0), Points(1.0)),
        )];
        l.range_rects(2..end + 3, &mut rects);
        assert_eq!(rects.len(), 3, "{rects:?}");
        assert_eq!(rects[0].origin.x, Points(-1.0));
        let line = &l.lines[0].info;
        let right = rects[1].origin.x.0 + rects[1].size.width.0;
        assert!((right - (line.x + line.width).0).abs() < 0.01, "{right}");
        assert_eq!(rects[2].origin.y, l.lines[1].info.y);
        l.range_rects(4..4, &mut rects);
        assert_eq!(rects.len(), 3);
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    fn one(s: &str) -> AttributedText {
        let mut t = AttributedText::default();
        t.push(
            s,
            ResolvedTextStyle {
                font_size: Points(16.0),
                ..Default::default()
            },
        );
        t
    }

    /// Glyphs taller than their line, or than a frame rounded down, are not
    /// cut at the frame; lines past a short frame are.
    #[test]
    fn glyphs_past_their_frame_widen_the_clip() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let overflow = |s: &str, line_height: f32, frame: Option<f32>| {
            let mut t = one(s);
            t.spans[0].style.line_height = Points(line_height);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let layout = layout.downcast::<LinuxLayout>().unwrap();
            layout_vertical_overflow(&t, layout, 0.0, frame.unwrap_or(size.height.0))
        };
        let (above, below) = overflow("ÅÉ gjpqy", 10.0, None);
        assert!(above > 0.0 && below > 0.0, "tight: {above} {below}");
        assert_eq!(overflow("ÅÉ gjpqy", 40.0, None), (0.0, 0.0), "loose");
        let natural = {
            let t = one("gjpqy");
            engine.measure(&engine.prepare(&t), None).height.0
        };
        let rounded = overflow("gjpqy", 0.0, Some(natural - 0.5));
        assert_eq!(rounded, (0.0, 1.0), "a frame rounded down");
        // A line height so tight that the baseline is at the box's bottom, in
        // the frame it measures and in one rounded down.
        for (font_size, line_height) in [(24.0, 16.0), (28.0, 20.0), (36.0, 24.0), (48.0, 32.0)] {
            let mut t = one("gjpqy");
            t.spans[0].style.font_size = Points(font_size);
            t.spans[0].style.line_height = Points(line_height);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let l = layout.downcast::<LinuxLayout>().unwrap();
            let bottom = l.lines[0].baseline + l.runs[0].font.extents.1;
            for frame in [size.height.0, size.height.0.floor(), size.height.0 - 0.9] {
                let (_, below) = layout_vertical_overflow(&t, l, 0.0, frame);
                assert!(
                    frame + below >= bottom,
                    "{font_size}/{line_height} in {frame}: {below} below, glyphs to {bottom}"
                );
            }
        }
        let cut = overflow("one\ntwo\nthree", 40.0, Some(40.0));
        assert_eq!(cut, (0.0, 0.0), "lines past the frame");
    }

    #[test]
    fn fallback_fonts_keep_the_line_height() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let h = |s: &str| engine.measure(&engine.prepare(&one(s)), None).height;
        let latin = h("Grace");
        assert_eq!(h("Grace你好世界"), latin, "CJK");
        assert_eq!(h("Grace😀"), latin, "emoji");
    }

    /// A line of fallback text alone (no run in the primary font) is as
    /// tall as the primary font's, with the same baseline, so it lines up
    /// with Latin or mixed text beside it; in mixed text the fallback
    /// glyphs stay on the line's baseline.
    #[test]
    fn fallback_only_lines_keep_the_primary_box() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let line = |s: &str| {
            let prepared = engine.prepare(&one(s));
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let layout = layout.downcast::<LinuxLayout>().unwrap();
            let runs: Vec<f32> = layout.runs.iter().map(|r| r.baseline).collect();
            (size.height, layout.lines[0].baseline, runs)
        };
        let (height, baseline, _) = line("Grace");
        for s in ["主会话", "😀", "你好世界"] {
            let (h, b, runs) = line(s);
            assert_eq!(h, height, "{s} height");
            assert_eq!(b, baseline, "{s} baseline");
            assert!(runs.iter().all(|&r| r == baseline), "{s} runs");
        }
        let (h, b, runs) = line("机器 macbook");
        assert_eq!((h, b), (height, baseline), "mixed");
        assert!(runs.iter().all(|&r| r == baseline), "mixed runs");
    }

    /// A line without a `lineHeight` holds its font's line gap, half above
    /// and half below, as a browser's does: lines without text and ones
    /// in a fallback font too.
    #[test]
    fn natural_lines_hold_the_font_line_gap() {
        let engine = PangoTextEngine::new("Liberation Sans".into());
        let desc = font_description(&one("a").spans[0].style, &engine.ui_family);
        let family = engine
            .ltr
            .load_font(&desc)
            .and_then(|f| f.describe().family());
        if family.as_deref() != Some("Liberation Sans") {
            return; // Not installed: another font may have no gap.
        }
        let m = engine.natural_metrics(&engine.ltr, &desc);
        assert!(m.gap > 0, "Liberation Sans has a line gap");
        let line = from_pango(m.ascent + m.descent + m.gap);
        let height = |s: &str| engine.measure(&engine.prepare(&one(s)), None).height.0;
        for (s, lines) in [
            ("Grace", 1),
            ("a\nb", 2),
            ("a\n\nb", 3),
            ("a\n", 2),
            ("你好", 1),
        ] {
            let (got, want) = (height(s), line * lines as f32);
            assert!((got - want).abs() < 0.01, "{s:?}: {got}, not {want}");
        }
        let prepared = engine.prepare(&one("Grace"));
        let layout = engine.layout(&prepared, engine.measure(&prepared, None));
        let baseline = layout.downcast::<LinuxLayout>().unwrap().lines[0].baseline;
        assert!((baseline - from_pango(m.ascent + m.gap / 2)).abs() < 0.01);
    }

    /// Lines without characters (an empty text's, the one after a final
    /// break) are as tall as ones with some, with a `lineHeight` or without,
    /// around the same baseline.
    #[test]
    fn lines_without_text_keep_the_line_height() {
        let engine = PangoTextEngine::new("sans-serif".into());
        // Each line's top, height and baseline, and the caret at its start.
        let lines = |s: &str, line_height: f32| {
            let style = ResolvedTextStyle {
                font_size: Points(14.0),
                line_height: Points(line_height),
                ..Default::default()
            };
            let mut t = AttributedText {
                paragraph_strut: Some(style),
                ..Default::default()
            };
            t.push(s, style);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, Some(Points(200.0)));
            let layout = engine.layout(&prepared, size);
            let layout = layout.downcast::<LinuxLayout>().unwrap();
            let lines: Vec<_> = layout
                .lines
                .iter()
                .map(|l| {
                    let caret =
                        layout.caret_rect(TextPosition::new(l.info.start, Default::default()));
                    (l.info.y, l.info.height, l.baseline, caret)
                })
                .collect();
            (size.height, lines)
        };
        for line_height in [0.0, 20.0, 40.0] {
            for (without, with) in [("", "x"), ("a\n", "a\nx"), ("\n", "x\nx")] {
                let got = lines(without, line_height);
                assert_eq!(got, lines(with, line_height), "{without:?} {line_height}");
                if line_height > 0.0 {
                    let count = got.1.len() as f32;
                    assert!((got.0.0 - line_height * count).abs() < 0.01, "{got:?}");
                }
            }
        }
        // Shorter than the font too.
        assert_eq!(lines("", 8.0).0, Points(8.0));
    }

    /// Pango aligns a line's runs to the baseline of the run that starts
    /// it, so the boxes are measured again when wrapping changes which run
    /// that is: every wrapped line still takes the primary font's box.
    #[test]
    fn wrapped_fallback_lines_keep_the_primary_box() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let one_line = {
            let prepared = engine.prepare(&one("Grace"));
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let line = &layout.downcast::<LinuxLayout>().unwrap().lines[0];
            (line.info.height, line.baseline - line.info.y.0)
        };
        for s in ["Grace 你好世界", "你好世界 Grace", "机器 macbook 主会话"] {
            let prepared = engine.prepare(&one(s));
            let natural = engine.measure(&prepared, None);
            for width in [natural.width.0 * 0.6, natural.width.0 + 1.0] {
                let size = engine.measure(&prepared, Some(Points(width)));
                let layout = engine.layout(&prepared, size);
                let lines = &layout.downcast::<LinuxLayout>().unwrap().lines;
                for line in lines.iter() {
                    let got = (line.info.height, line.baseline - line.info.y.0);
                    assert_eq!(got, one_line, "{s} at {width}, {} lines", lines.len());
                }
            }
        }
    }
    /// The core shares measurements between the widths from a text's widest
    /// line to the one measured (`breaks_lines_greedily`): each of them
    /// must measure the same.
    #[test]
    fn widths_that_hold_the_widest_line_measure_the_same() {
        let engine = PangoTextEngine::new("sans-serif".into());
        let texts = [
            "The quick brown fox jumps over the lazy dog, and keeps running through the long grass until the evening comes.",
            "第 12 条消息：开始处理 T-1012，很快完成。窗口尺寸变化时每一段文字都要按新的宽度重新折行，详情见 PR 的说明。",
            "混合 mixed 文本 with `code` 和 punctuation，「引号」、括号（如此）以及 https://example.com/a/very/long/path/that/has/no/spaces/at/all 这样的链接。",
            "first line\nsecond line that is rather longer than the first\n\nafter a blank line",
        ];
        for text in texts {
            let mut attributed = nsh_core::AttributedText::default();
            attributed.push(text, nsh_core::ResolvedTextStyle::default());
            let prepared = engine.prepare(&attributed);
            for width in (60..700).step_by(23) {
                let measured = engine.measure(&prepared, Some(Points(width as f32)));
                let narrowest = measured.width.0.ceil() as i32;
                for narrower in narrowest..width {
                    let size = engine.measure(&prepared, Some(Points(narrower as f32)));
                    assert_eq!(
                        size.height, measured.height,
                        "{text} at {narrower}, from {width}"
                    );
                    assert_eq!(
                        size.width, measured.width,
                        "{text} at {narrower}, from {width}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod font_rendering_tests {
    use pangocairo::cairo::{HintMetrics, HintStyle};

    use super::*;

    /// By default layout is unhinted and drawing slightly hinted; hinted
    /// metrics (manual font rendering) hint and round layout too.
    #[test]
    fn layout_follows_hint_metrics() {
        let default = FontRendering::default();
        let layout = font_options(default, false).unwrap();
        assert_eq!(layout.hint_style(), HintStyle::None);
        assert_eq!(layout.hint_metrics(), HintMetrics::Off);
        assert_eq!(
            font_options(default, true).unwrap().hint_style(),
            HintStyle::Slight
        );

        let manual = FontRendering {
            hint_style: HintStyle::Full,
            hint_metrics: true,
            manual: true,
            ..default
        };
        let layout = font_options(manual, false).unwrap();
        assert_eq!(layout.hint_style(), HintStyle::Full);
        assert_eq!(layout.hint_metrics(), HintMetrics::On);
        let font_map = pangocairo::FontMap::new();
        assert!(context(&font_map, manual, false).is_round_glyph_positions());
        assert!(!context(&font_map, default, false).is_round_glyph_positions());
    }

    #[test]
    fn cff_unhinted_draw_gates_on_automatic_unhinted_metrics() {
        let default = FontRendering::default();
        assert!(should_unhint_cff_draw(default));
        assert!(!should_unhint_cff_draw(FontRendering {
            hint_metrics: true,
            ..default
        }));
        assert!(!should_unhint_cff_draw(FontRendering {
            hint_style: HintStyle::None,
            ..default
        }));
        assert!(!should_unhint_cff_draw(FontRendering {
            manual: true,
            ..default
        }));
    }

    #[test]
    fn is_cff_sfnt_detects_otf_and_ttc_headers() {
        use std::io::Cursor;

        assert!(is_cff_sfnt(Cursor::new(b"OTTO\x00\x01\x00\x00")));
        assert!(!is_cff_sfnt(Cursor::new(b"\x00\x01\x00\x00\x00\x0c")));
        assert!(!is_cff_sfnt(Cursor::new(b"true\x00\x01\x00\x00")));
        assert!(!is_cff_sfnt(Cursor::new(b"")));
        assert!(!is_cff_sfnt(Cursor::new(b"OT")));

        let make_ttc = |num_fonts: u32, face_magic: &[u8; 4]| {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"ttcf");
            buf.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
            buf.extend_from_slice(&num_fonts.to_be_bytes());
            buf.extend_from_slice(&16_u32.to_be_bytes());
            buf.extend_from_slice(face_magic);
            buf
        };
        assert!(is_cff_sfnt(Cursor::new(make_ttc(1, b"OTTO"))));
        assert!(!is_cff_sfnt(Cursor::new(make_ttc(1, b"\x00\x01\x00\x00"))));
        assert!(!is_cff_sfnt(Cursor::new(make_ttc(0, b"OTTO"))));
        assert!(!is_cff_sfnt(Cursor::new(b"ttcf\x00\x01\x00\x00")));
    }

    #[test]
    fn main_font_uses_unhinted_context_only_for_cff_faces() {
        use pangocairo::prelude::PangoCairoFontExt;

        let default = FontRendering::default();
        assert!(should_unhint_cff_draw(default));
        let map = pangocairo::FontMap::default();
        let probe_ctx = context(&map, default, true);
        let hint_style_of = |font: &pango::Font| {
            let cairo_font = font
                .clone()
                .downcast::<pangocairo::Font>()
                .expect("pangocairo font");
            cairo_font
                .scaled_font()
                .unwrap()
                .font_options()
                .unwrap()
                .hint_style()
        };

        let cff_desc = pango::FontDescription::from_string("Noto Sans CJK SC 13px");
        if let Some(cff_probe) = map.load_font(&probe_ctx, &cff_desc)
            && let Some(path) = font_file_of(&cff_probe)
            && is_cff_font_file(&path)
        {
            let loaded = main_font(&Arc::<str>::from(format!("Noto Sans CJK SC 13px\n{path}")))
                .expect("Noto Sans CJK SC loaded");
            assert_eq!(hint_style_of(&loaded), HintStyle::None);
        }

        let ttf_desc = pango::FontDescription::from_string("DejaVu Sans 13px");
        if let Some(ttf_probe) = map.load_font(&probe_ctx, &ttf_desc)
            && let Some(path) = font_file_of(&ttf_probe)
            && !is_cff_font_file(&path)
        {
            let loaded = main_font(&Arc::<str>::from(format!("DejaVu Sans 13px\n{path}")))
                .expect("DejaVu Sans loaded");
            assert_eq!(hint_style_of(&loaded), HintStyle::Slight);
        }
    }
}
