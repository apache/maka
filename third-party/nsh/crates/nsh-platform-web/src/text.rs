//! Text layout for the web: line breaking runs here, widths come from the
//! browser (a hidden run measured in the DOM, the `nsh.measure_text`
//! import), and the DOM draws the result run by run at the positions laid
//! out here, so what was measured is what is drawn (the browser never
//! wraps a run itself).
//!
//! Lines break after spaces, around CJK characters and at `\n`, except
//! where the line start and end rules forbid it (closing punctuation never
//! starts a line, opening punctuation never ends one: [`wrap`]); a word
//! longer than the line breaks between characters. That is a subset of
//! UAX #14, enough for app text. After line breaking, each line's pieces
//! take their UAX #9 visual positions. Odd-level DOM runs shape right to left
//! with a bidi override, and their hit and caret stops measure from the right;
//! the runs and caret offsets stay in logical order.

use std::{
    borrow::Cow,
    cell::RefCell,
    ops::Range,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use nsh_core::{
    AttributedText, Bounds, EllipsizeMode, Point, Points, ResolvedTextStyle, Size, TextAlign,
    TextEngine, TextLayout, TextLine, TextPosition, text_edit::next_cluster,
};
use rustc_hash::{FxHashMap, FxHashSet};

#[cfg(test)]
pub(crate) use self::joining::joining_type;
use self::{
    css::{FontSettings, figure_width, measured_by_char},
    hit::Stop,
};
pub(crate) use self::{
    css::{css_font, font_variant_numeric},
    joining::{JOIN_END, JOIN_START, JoiningType},
};
use crate::ffi;

mod bidi;
mod css;
pub(crate) use css::family_list;
mod hit;
mod joining;
mod wrap;

/// The placeholder character of an inline attachment.
const OBJECT: char = '\u{fffc}';

/// What a style's width cache is keyed by: font, numeric variant, explicit
/// features and variable font axes.
type StyleKey = (Arc<str>, Option<Arc<str>>, FontSettings);

/// Maximum cached token widths across all styles before the table resets.
const MAX_CACHED_WIDTHS: usize = 20_000;

/// Two-level width cache: grouped by style so token lookups hash and borrow
/// `&str` directly without cloning fonts or allocating strings on cache hits.
#[derive(Default)]
struct WidthCache {
    by_style: FxHashMap<StyleKey, FxHashMap<Box<str>, f32>>,
    entries: usize,
}

impl WidthCache {
    fn clear(&mut self) {
        self.by_style.clear();
        self.entries = 0;
    }

    fn insert(&mut self, key: StyleKey, text: Box<str>, width: f32) {
        let map = self.by_style.entry(key).or_default();
        if map.insert(text, width).is_none() {
            self.entries += 1;
        }
    }
}

fn measure_one(font: &str, numeric: Option<&str>, settings: FontSettings, text: &str) -> f32 {
    if numeric.is_some() || settings != Default::default() {
        ffi::measure_numeric_text(font, numeric.unwrap_or("normal"), &settings.css(), text)
    } else {
        ffi::measure_text(font, text)
    }
}

#[inline]
fn with_letter_spacing(run: &RunStyle, text: &str, advance: f32) -> f32 {
    if text.is_empty() || run.style.letter_spacing.0 == 0.0 {
        advance
    } else {
        advance + run.style.letter_spacing.0 * cluster_count(text) as f32
    }
}

#[inline]
fn style_key(run: &RunStyle) -> StyleKey {
    (
        run.font.clone(),
        run.numeric.clone(),
        FontSettings::of(&run.style),
    )
}

/// `text` wrapped with synthetic U+200D at the edges indicated by `join`
/// (`JOIN_START | JOIN_END`), borrowing `text` without allocating when `join == 0`.
#[inline]
fn shaped_cow(text: &str, join: u8) -> Cow<'_, str> {
    match join & (JOIN_START | JOIN_END) {
        0 => Cow::Borrowed(text),
        JOIN_START => {
            let mut s = String::with_capacity(text.len() + '\u{200d}'.len_utf8());
            s.push('\u{200d}');
            s.push_str(text);
            Cow::Owned(s)
        }
        JOIN_END => {
            let mut s = String::with_capacity(text.len() + '\u{200d}'.len_utf8());
            s.push_str(text);
            s.push('\u{200d}');
            Cow::Owned(s)
        }
        _ => {
            let mut s = String::with_capacity(text.len() + 2 * '\u{200d}'.len_utf8());
            s.push('\u{200d}');
            s.push_str(text);
            s.push('\u{200d}');
            Cow::Owned(s)
        }
    }
}

#[derive(Default)]
pub(crate) struct WebTextEngine {
    /// Width of `(font, numeric variant, font settings)` -> `text`.
    widths: RefCell<WidthCache>,
    /// Ascent and descent of a font.
    metrics: RefCell<FxHashMap<Arc<str>, (f32, f32)>>,
    /// The x height of a font (attachments in the middle of a line).
    x_heights: RefCell<FxHashMap<Arc<str>, f32>>,
    /// The long texts prepared last, newest last: an edit of one keeps the
    /// pieces and lines outside what it changed ([`Recent`]).
    recent: RefCell<Vec<Recent>>,
}

impl WebTextEngine {
    /// Forgets the measurements: a font finished loading, so what was
    /// measured with a fallback font is stale, or the pixel ratio changed.
    pub(crate) fn clear_caches(&self) {
        self.widths.borrow_mut().clear();
        self.metrics.borrow_mut().clear();
        self.x_heights.borrow_mut().clear();
        // Their pieces' widths are stale too.
        self.recent.borrow_mut().clear();
    }

    fn x_height(&self, font: &Arc<str>, size: f32) -> f32 {
        if let Some(&x) = self.x_heights.borrow().get(font) {
            return x;
        }
        let x = match ffi::font_x_height(font) {
            x if x > 0.0 => x,
            // As `TextLine::x_height` estimates it.
            _ => size * 0.5,
        };
        self.x_heights.borrow_mut().insert(font.clone(), x);
        x
    }

    /// The width of `text` in a run style's font and numeric variant.
    fn width(
        &self,
        font: &Arc<str>,
        numeric: Option<&Arc<str>>,
        settings: FontSettings,
        text: &str,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        // A figure is measured by its characters and pairs, each once: a
        // live value lays the page out for no new one, and its strings, new
        // on every update, stay out of the cache.
        if settings.features == Default::default()
            && text.chars().nth(1).is_some()
            && measured_by_char(text)
        {
            return figure_width(text, |part| self.measured(font, numeric, settings, part));
        }
        self.measured(font, numeric, settings, text)
    }

    /// The width of `text` measured whole, cached.
    fn measured(
        &self,
        font: &Arc<str>,
        numeric: Option<&Arc<str>>,
        settings: FontSettings,
        text: &str,
    ) -> f32 {
        let style_key = (font.clone(), numeric.cloned(), settings);
        if let Some(&w) = self
            .widths
            .borrow()
            .by_style
            .get(&style_key)
            .and_then(|m| m.get(text))
        {
            return w;
        }
        let w = measure_one(font, numeric.map(Arc::as_ref), settings, text);
        let mut widths = self.widths.borrow_mut();
        // Bounded: a long-running app measures many distinct strings.
        if widths.entries > MAX_CACHED_WIDTHS {
            widths.clear();
        }
        widths.insert(style_key, Box::from(text), w);
        w
    }

    fn run_width(&self, run: &RunStyle, text: &str, join: u8) -> f32 {
        let shaped = shaped_cow(text, join);
        let advance = self.width(
            &run.font,
            run.numeric.as_ref(),
            FontSettings::of(&run.style),
            &shaped,
        );
        with_letter_spacing(run, text, advance)
    }

    /// Measures all `AtomKind::Text` / `AtomKind::Space` entries in `atoms`
    /// (or only `indices` when `Some`), batching every uncached token
    /// (including characters and adjacent pairs of figures) into a single
    /// browser layout pass.
    fn measure_atoms_subset(
        &self,
        styles: &[RunStyle],
        atoms: &mut [Atom],
        indices: Option<&[usize]>,
    ) {
        let count = indices.map_or(atoms.len(), <[usize]>::len);
        if count == 0 {
            return;
        }
        // Evict before scanning so every entry resolved or inserted during this
        // call stays in the cache through the fill pass below.
        {
            let mut cache = self.widths.borrow_mut();
            if cache.entries > MAX_CACHED_WIDTHS {
                cache.clear();
            }
        }

        // Deduplicate span styles by `(font, numeric, settings)` so multiple
        // spans with identical font metrics share cache lookups and batch tokens.
        let mut unique_keys: Vec<StyleKey> = Vec::new();
        let mut style_to_canon: Vec<Option<usize>> = vec![None; styles.len()];
        let mut pending: Vec<(usize, Box<str>)> = Vec::new();
        let mut pending_seen: FxHashSet<(usize, Box<str>)> = FxHashSet::default();
        let mut unresolved: Vec<usize> = Vec::new();

        {
            let cache = self.widths.borrow();
            let mut cached_maps: Vec<Option<&FxHashMap<Box<str>, f32>>> = Vec::new();

            let mut visit = |idx: usize, atom: &mut Atom| {
                if atom.padding_glue
                    || !matches!(atom.kind, AtomKind::Text | AtomKind::Space)
                    || atom.text.is_empty()
                {
                    return;
                }
                let style_i = atom.style as usize;
                let Some(run) = styles.get(style_i) else {
                    return;
                };
                let canon_i = *style_to_canon[style_i].get_or_insert_with(|| {
                    let key = style_key(run);
                    if let Some(pos) = unique_keys.iter().position(|k| k == &key) {
                        pos
                    } else {
                        let pos = unique_keys.len();
                        cached_maps.push(cache.by_style.get(&key));
                        unique_keys.push(key);
                        pos
                    }
                });
                let style_map = cached_maps[canon_i];
                let clean: &str = &atom.text;
                let is_figure = atom.join == 0
                    && run.style.font_feature_settings == Default::default()
                    && clean.chars().nth(1).is_some()
                    && measured_by_char(clean);
                if is_figure {
                    let mut all_cached = true;
                    let mut prev_start: Option<usize> = None;
                    for (i, c) in clean.char_indices() {
                        let end = i + c.len_utf8();
                        let ch = &clean[i..end];
                        if style_map.and_then(|m| m.get(ch)).is_none() {
                            all_cached = false;
                            let owned: Box<str> = Box::from(ch);
                            if pending_seen.insert((canon_i, owned.clone())) {
                                pending.push((canon_i, owned));
                            }
                        }
                        if let Some(start) = prev_start {
                            let pair = &clean[start..end];
                            if style_map.and_then(|m| m.get(pair)).is_none() {
                                all_cached = false;
                                let owned: Box<str> = Box::from(pair);
                                if pending_seen.insert((canon_i, owned.clone())) {
                                    pending.push((canon_i, owned));
                                }
                            }
                        }
                        prev_start = Some(i);
                    }
                    if all_cached {
                        let map = style_map.expect("all figure parts cached");
                        let advance = figure_width(clean, |part| map[part]);
                        atom.width = with_letter_spacing(run, clean, advance);
                    } else {
                        unresolved.push(idx);
                    }
                } else {
                    let shaped = shaped_cow(clean, atom.join);
                    if let Some(&advance) = style_map.and_then(|m| m.get(shaped.as_ref())) {
                        atom.width = with_letter_spacing(run, clean, advance);
                    } else {
                        let owned: Box<str> = shaped.into_owned().into_boxed_str();
                        if pending_seen.insert((canon_i, owned.clone())) {
                            pending.push((canon_i, owned));
                        }
                        unresolved.push(idx);
                    }
                }
            };

            match indices {
                Some(indices) => {
                    for &idx in indices {
                        visit(idx, &mut atoms[idx]);
                    }
                }
                None => {
                    for (idx, atom) in atoms.iter_mut().enumerate() {
                        visit(idx, atom);
                    }
                }
            }
        }

        if pending.is_empty() {
            return;
        }
        drop(pending_seen);

        if pending.len() == 1 {
            let (canon_i, text) = pending.pop().unwrap();
            let (font, numeric, settings) = &unique_keys[canon_i];
            let w = measure_one(font, numeric.as_deref(), *settings, &text);
            self.widths
                .borrow_mut()
                .insert(unique_keys[canon_i].clone(), text, w);
        } else {
            let mut batch_style_map: Vec<Option<u32>> = vec![None; unique_keys.len()];
            let mut styles_buf: Vec<u8> = Vec::new();
            let mut styles_meta: Vec<u32> = Vec::new();
            let mut texts_buf: Vec<u8> = Vec::new();
            let mut items_meta: Vec<u32> = Vec::with_capacity(pending.len() * 3);

            for &(canon_i, ref text) in &pending {
                let batch_style = *batch_style_map[canon_i].get_or_insert_with(|| {
                    let idx = (styles_meta.len() / 6) as u32;
                    let (font, numeric, settings) = &unique_keys[canon_i];
                    let push_str = |buf: &mut Vec<u8>, s: &str| -> (u32, u32) {
                        let off = buf.len() as u32;
                        buf.extend_from_slice(s.as_bytes());
                        (off, s.len() as u32)
                    };
                    let (fo, fl) = push_str(&mut styles_buf, font);
                    let (no, nl) =
                        push_str(&mut styles_buf, numeric.as_deref().unwrap_or("normal"));
                    let (eo, el) = push_str(&mut styles_buf, &settings.css());
                    styles_meta.extend_from_slice(&[fo, fl, no, nl, eo, el]);
                    idx
                });
                let off = texts_buf.len() as u32;
                texts_buf.extend_from_slice(text.as_bytes());
                items_meta.extend_from_slice(&[batch_style, off, text.len() as u32]);
            }

            let mut results = vec![0.0f32; pending.len()];
            ffi::measure_text_batch(
                &styles_buf,
                &styles_meta,
                &texts_buf,
                &items_meta,
                &mut results,
            );

            let mut cache = self.widths.borrow_mut();
            for ((canon_i, text), width) in pending.into_iter().zip(results) {
                cache.insert(unique_keys[canon_i].clone(), text, width);
            }
        }

        let cache = self.widths.borrow();
        for idx in unresolved {
            let atom = &mut atoms[idx];
            let style_i = atom.style as usize;
            let run = &styles[style_i];
            let canon_i = style_to_canon[style_i].expect("unresolved atom visited");
            let map = &cache.by_style[&unique_keys[canon_i]];
            let clean: &str = &atom.text;
            let advance = if atom.join == 0
                && run.style.font_feature_settings == Default::default()
                && clean.chars().nth(1).is_some()
                && measured_by_char(clean)
            {
                figure_width(clean, |part| map[part])
            } else {
                let shaped = shaped_cow(clean, atom.join);
                map[shaped.as_ref()]
            };
            atom.width = with_letter_spacing(run, clean, advance);
        }
    }

    fn metrics(&self, font: &Arc<str>, size: f32) -> (f32, f32) {
        if let Some(&m) = self.metrics.borrow().get(font) {
            return m;
        }
        let m = line_extents(font, size);
        self.metrics.borrow_mut().insert(font.clone(), m);
        m
    }

    /// Where the caret can stand on line `i` of `layout`: measured at the
    /// first call and kept with the layout, which is as stale as the
    /// measurements are once a font loads (the page lays out again then).
    fn stops<'l>(&self, layout: &'l WebLayout, i: usize) -> &'l [Stop] {
        let Some(line) = layout.hit.get(i) else {
            return &[];
        };
        line.stops
            .get_or_init(|| {
                let mut stops = Vec::new();
                for part in &line.parts {
                    let Some(run) = layout.styles.get(usize::from(part.style)) else {
                        continue;
                    };
                    // An attachment: one unit, its box.
                    let Some(t) = &part.text else {
                        hit::push_stops(
                            &mut stops,
                            part.x,
                            part.width,
                            part.start,
                            false,
                            None,
                            |_| (0.0, 0.0),
                        );
                        continue;
                    };
                    // The piece's characters, its drawn run and what the
                    // run holds before it.
                    let Some((drawn, text, before)) = layout.runs.get(t.run).and_then(|drawn| {
                        let end = t.byte.checked_add(t.len)?;
                        Some((
                            drawn,
                            drawn.text.get(t.byte..end)?,
                            drawn.text.get(..t.byte)?,
                        ))
                    }) else {
                        log::warn!("a piece of a line lost its run");
                        continue;
                    };
                    // Measured in the whole drawn run: an ellipsis or a
                    // neighbouring piece can change bidi ordering, and edge
                    // joiners shape cursive glyphs at style boundaries.
                    debug_assert!(!drawn.ellipsis || drawn.join & JOIN_END == 0);
                    let lead = u32::from(drawn.join & JOIN_START != 0);
                    let base = lead
                        .saturating_add(u32::try_from(before.encode_utf16().count()).unwrap_or(0));
                    let mut ranges = Vec::new();
                    let (mut byte, mut unit) = (0, base);
                    while byte < text.len() {
                        let next = next_cluster(text, byte);
                        let Some(cluster) = text.get(byte..next).filter(|_| next > byte) else {
                            break;
                        };
                        let end = unit.saturating_add(
                            u32::try_from(cluster.encode_utf16().count()).unwrap_or(0),
                        );
                        ranges.push([unit, end]);
                        unit = end;
                        byte = next;
                    }
                    let shaped = shaped_cow(&drawn.text, drawn.join);
                    let mut boxes = vec![[0.0; 2]; ranges.len()];
                    ffi::text_cluster_boxes(
                        &run.font,
                        (
                            run.numeric.as_deref().unwrap_or(""),
                            &FontSettings::of(&run.style).css(),
                        ),
                        (run.style.letter_spacing.0, drawn.word_spacing),
                        &shaped,
                        drawn.rtl,
                        &ranges,
                        &mut boxes,
                    );
                    let mut boxes = boxes.into_iter();
                    hit::push_stops(
                        &mut stops,
                        drawn.x,
                        part.width,
                        part.start,
                        drawn.rtl,
                        Some(text),
                        |_| {
                            boxes
                                .next()
                                .map_or((0.0, 0.0), |[left, right]| (left, right))
                        },
                    );
                }
                if let Some(t) = &line.trailing {
                    hit::push_space_stops(&mut stops, t.x, t.start, &t.widths);
                }
                stops
            })
            .as_slice()
    }
}

/// A style of a prepared text: its CSS font and metrics.
#[derive(Debug, Clone)]
pub(crate) struct RunStyle {
    pub(crate) style: ResolvedTextStyle,
    pub(crate) font: Arc<str>,
    /// Its `font-variant-numeric`, which the width measurements take.
    numeric: Option<Arc<str>>,
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
}

impl RunStyle {
    /// The height of a line of this style alone, and where the glyphs'
    /// top sits in it (CSS half-leading). The browser floors the half
    /// above the glyphs, so an odd leading puts its extra point below
    /// them: laid out at the exact half, the DOM run (`placeRun`) would be
    /// offset half a point and drawn a pixel lower (#5974).
    fn line(&self) -> (f32, f32) {
        let natural = self.ascent + self.descent;
        if self.style.line_height.0 > 0.0 {
            let h = self.style.line_height.0;
            (h, ((h - natural) / 2.0).floor())
        } else {
            (natural, 0.0)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum AtomKind {
    /// Text; the line may break after it where the characters on either
    /// side allow ([`wrap::breaks_between`]).
    Text,
    /// Spaces (do not count at the end of a line).
    Space,
    /// A forced line break.
    Newline,
    /// An inline attachment: width, how far its top is above the baseline,
    /// and what its line reserves above and below the baseline
    /// (`TextAttachment::ascent` and `extent`).
    Attachment(f32, f32, f32, f32),
}

/// A piece of text that is never broken across lines (except words wider
/// than a line).
#[derive(Debug, Clone)]
struct Atom {
    text: Rc<str>,
    style: u16,
    width: f32,
    kind: AtomKind,
    /// The synthetic word joiner of a span's horizontal padding: zero wide,
    /// kept for line breaking but never drawn in the DOM.
    padding_glue: bool,
    /// UTF-16 offsets in the text.
    start: u32,
    end: u32,
    /// A character of a word wider than a line ([`wrap::Item::in_wide_word`]).
    in_wide_word: bool,
    /// Synthetic U+200D needed at this piece's edges (`JOIN_START | JOIN_END`).
    join: u8,
}

/// What [`WebTextEngine::prepare`] makes.
#[derive(Debug)]
pub(crate) struct Prepared {
    atoms: Rc<[Atom]>,
    /// Its lines at the widths it was broken at ([`Broken`]).
    lines: LinesCache,
    /// The text it is an edit of, whose lines it reuses where the edit
    /// cannot have changed them.
    base: Option<Base>,
    styles: Arc<[RunStyle]>,
    align: TextAlign,
    max_lines: u32,
    ellipsize: EllipsizeMode,
    no_wrap: bool,
    rtl: bool,
    /// `textIndent`: how far the first line of each paragraph starts in.
    indent: f32,
    /// The UTF-16 ranges of the text's links (`AttributedText::links`), in
    /// their order.
    links: Box<[(u32, u32)]>,
}

/// One drawn run.
#[derive(Debug, Clone)]
pub(crate) struct Run {
    pub(crate) x: f32,
    /// Its resolved bidi level is odd: the DOM shapes it right to left.
    pub(crate) rtl: bool,
    /// Top of the glyph box (ascent above the baseline).
    pub(crate) y: f32,
    pub(crate) text: String,
    pub(crate) style: u16,
    /// Offset of its first character (UTF-16 units); `None` when it begins
    /// with a truncated line's `…`, which belongs to no offset.
    pub(crate) start: Option<u32>,
    /// Its characters in links: `(from, to, link)`, UTF-16 units in the
    /// run and an index into `AttributedText::links` (the innermost).
    /// They stay in the run, whose shaping and bidi order they keep.
    pub(crate) links: Vec<(u32, u32, u16)>,
    /// It ends with a truncated line's `…`, which belongs to no offset.
    ellipsis: bool,
    /// What follows the run when the text is copied: the line's break (a
    /// newline, or the spaces a wrap dropped) after its last run.
    pub(crate) after: String,
    /// The height of its line when it is not the run's own (a line height
    /// the text sets, a taller run beside it): the DOM gives the run a line
    /// box that tall around its baseline, so a selection highlights the
    /// whole line, as a browser's own text does.
    pub(crate) line_height: Option<f32>,
    /// What each of its spaces is wider by on a justified line (CSS
    /// `word-spacing`), 0 where it holds none or its line is not spread.
    pub(crate) word_spacing: f32,
    /// Synthetic U+200D at run edges (`JOIN_START | JOIN_END`) where a style
    /// boundary splits two cursive characters that join across it.
    pub(crate) join: u8,
}

/// A box of a span background, behind the runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Background {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) radius: f32,
    pub(crate) color: nsh_core::Color,
}

/// A final layout.
#[derive(Debug)]
pub(crate) struct WebLayout {
    pub(crate) runs: Vec<Run>,
    /// Span backgrounds, drawn behind the runs: one box per span and line,
    /// across the runs of the styles inside it.
    pub(crate) backgrounds: Vec<Background>,
    pub(crate) styles: Arc<[RunStyle]>,
    lines: Vec<TextLine>,
    /// What the caret stops of each line are made of, line for line as
    /// `lines`.
    hit: Vec<HitLine>,
    attachments: Vec<Option<(f32, f32)>>,
    /// `numberOfLines` cut lines off (the last one shown ends in `…`
    /// unless the text clips): the runs hold less than the text.
    cut: bool,
}

impl WebLayout {
    /// What `text` is named by when this layout cut it: all of it but its
    /// hidden runs and attachments (which the runs never hold), as iOS and
    /// macOS name theirs, not the lines left and the `…`. `None` when
    /// nothing was cut, where the runs say it all.
    pub(crate) fn spoken_label(&self, text: &AttributedText) -> Option<String> {
        self.cut.then(|| {
            let mut s: String = text
                .visible_text()
                .chars()
                .filter(|&c| c != nsh_core::ATTACHMENT_CHAR)
                .collect();
            s.truncate(s.trim_end().len());
            s
        })
    }

    /// The inline views of `text`, in text order: where the layout put each
    /// (in the content box), and among the runs
    /// (as [`attachment_place`](Self::attachment_place)); `None` for one cut off
    /// with the lines after `numberOfLines`. The padding of spans is no view,
    /// and hidden views are left out, as [`AttributedText::visible_text`]
    /// leaves out both: the views stand for its placeholders one by one.
    pub(crate) fn inline_views(&self, text: &AttributedText) -> Vec<Option<InlineView>> {
        if text.attachments.is_empty() {
            return Vec::new();
        }
        // Each attachment's run by its offset, line by line.
        let mut beside = FxHashMap::default();
        let mut waiting = Vec::new();
        for line in &self.hit {
            let mut before = None;
            for part in &line.parts {
                match (&part.text, before) {
                    (Some(t), _) => {
                        // Those before the first run of their line, or alone
                        // on lines above.
                        for at in waiting.drain(..) {
                            beside.insert(at, (t.run, RunSide::Before));
                        }
                        before = Some(t.run);
                    }
                    (None, Some(run)) => {
                        beside.insert(part.start, (run, RunSide::After));
                    }
                    (None, None) => waiting.push(part.start),
                }
            }
        }
        // Alone on the last lines: after the break that led to them.
        for at in waiting {
            let end = self.runs.len().checked_sub(1);
            beside.insert(
                at,
                end.map_or((0, RunSide::Before), |run| (run, RunSide::AfterBreak)),
            );
        }
        text.attachments
            .iter()
            .zip(&self.attachments)
            .filter(|(a, _)| a.height > Points::ZERO && !text.hidden_at(a.index))
            .map(|(a, at)| {
                let (x, y) = (*at)?;
                let &(run, side) = beside.get(&a.index).unwrap_or(&(0, RunSide::Before));
                Some(InlineView { x, y, run, side })
            })
            .collect()
    }

    /// Where a copy of the text puts the attachment at UTF-16 offset
    /// `index` among the runs, which hold no attachments: after the
    /// characters of run `r` (`false`: before the line's break after them)
    /// or before them (`true`). It goes after the last run before it on its
    /// line, else before the first after it on its line, else before the
    /// first run of a later line, else after the last run (or `(0, false)`
    /// when the laid-out text holds only attachments). `None` when it is
    /// not laid out (cut off with the lines after `numberOfLines`).
    pub(crate) fn attachment_place(&self, index: u32) -> Option<(usize, bool)> {
        let run_of = |p: &HitPart| p.text.as_ref().map(|t| t.run);
        for (n, line) in self.hit.iter().enumerate() {
            let Some(at) = line
                .parts
                .iter()
                .position(|p| p.text.is_none() && p.start == index)
            else {
                continue;
            };
            if let Some(r) = line.parts[..at].iter().rev().find_map(run_of) {
                return Some((r, false));
            }
            if let Some(r) = line.parts[at + 1..].iter().find_map(run_of) {
                return Some((r, true));
            }
            if let Some(r) = self.hit[n + 1..]
                .iter()
                .flat_map(|l| &l.parts)
                .find_map(run_of)
            {
                return Some((r, true));
            }
            return Some((self.runs.len().saturating_sub(1), false));
        }
        None
    }
}

/// Where an inline view of a text is: see [`WebLayout::inline_views`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InlineView {
    pub(crate) x: f32,
    pub(crate) y: f32,
    /// The run it is read beside, and on which side.
    pub(crate) run: usize,
    pub(crate) side: RunSide,
}

/// Where an inline view is beside a run; `nsh.js` (`placeInline`) reads the
/// numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum RunSide {
    /// After its characters, before its line's break.
    After = 0,
    Before = 1,
    /// After its line's break.
    AfterBreak = 2,
}

/// A line's drawn pieces, for hit testing, and where the caret can stand on
/// it: measured at the first hit test of the line, when the text is
/// selected or edited, not for every layout.
#[derive(Debug)]
struct HitLine {
    parts: Vec<HitPart>,
    /// The spaces that end its paragraph, which are not drawn.
    trailing: Option<TrailingSpaces>,
    stops: OnceLock<Vec<Stop>>,
}

/// Spaces at the end of a paragraph's last line (before a hard break or at
/// the end of the text): not drawn, but the caret after each stands past
/// it, as on CoreText and Pango, so a space typed at the end of a line
/// moves the caret. A soft wrap's spaces are not kept: they take no room.
/// Only for left-aligned left-to-right lines, where the spaces hang past the
/// drawn end inside the box; right, centered and RTL lines keep them out.
#[derive(Debug)]
struct TrailingSpaces {
    /// Where the drawn text ends.
    x: f32,
    /// The offset of the first space.
    start: u32,
    /// Each space's width; a space atom holds only `' '` and `'\t'`, one
    /// UTF-16 unit each.
    widths: Vec<f32>,
}

/// A piece of a line as laid out, without the ellipsis (never selected).
#[derive(Debug)]
struct HitPart {
    x: f32,
    width: f32,
    style: u16,
    /// Offset of its first character.
    start: u32,
    /// Its characters; `None` for an attachment.
    text: Option<RunText>,
}

/// Where a piece's characters are in the layout's runs (they are drawn
/// there, so they are not kept twice): bytes `byte..byte + len` of run
/// `run`.
#[derive(Debug)]
struct RunText {
    run: usize,
    byte: usize,
    len: usize,
}

impl wrap::Item for Atom {
    fn piece(&self) -> wrap::Piece {
        match self.kind {
            AtomKind::Text => wrap::Piece::Text,
            AtomKind::Space => wrap::Piece::Space,
            AtomKind::Newline => wrap::Piece::Newline,
            AtomKind::Attachment(..) => wrap::Piece::Object,
        }
    }

    fn width(&self) -> f32 {
        match self.kind {
            AtomKind::Attachment(w, ..) => w,
            _ => self.width,
        }
    }

    fn text(&self) -> &str {
        &self.text
    }

    fn in_wide_word(&self) -> bool {
        self.in_wide_word
    }
}

#[derive(Debug, Clone, Copy)]
struct LineBox {
    /// Atoms `start..end`.
    start: usize,
    end: usize,
    /// The last atom breaking the line looked at ([`wrap::Filled::next`]).
    next: usize,
    /// Width without trailing spaces.
    width: f32,
    /// How far the line starts in (`textIndent`).
    indent: f32,
    height: f32,
    /// The largest ascent (with half-leading) above the baseline.
    above: f32,
}

/// The `font-weight` range a face covers: its `wght` axis for a variable
/// font, else its one OS/2 weight. A single-value `FontFace` descriptor pins
/// a variable font's `wght` axis, so every requested weight would draw at the
/// default instance.
fn weight_range(font: &skrifa::FontRef<'_>) -> (u16, u16) {
    use skrifa::MetadataProvider as _;
    let weight = font_weight(font);
    font.axes()
        .iter()
        .find(|a| a.tag() == skrifa::Tag::new(b"wght"))
        .map(|a| {
            let (lo, hi) = (
                a.min_value().round().clamp(1.0, 1000.0),
                a.max_value().round().clamp(1.0, 1000.0),
            );
            (lo as u16, hi as u16)
        })
        .filter(|(lo, hi)| lo < hi)
        .unwrap_or((weight, weight))
}

#[cfg(test)]
impl Prepared {
    /// Whether it was prepared as an edit of a recent text ([`Base`]).
    pub(crate) fn is_edit(&self) -> bool {
        self.base.is_some()
    }

    /// Its atoms, for comparing.
    pub(crate) fn atoms_debug(&self) -> String {
        format!("{:?}", self.atoms)
    }
}

/// The lines of a prepared text at one maximum width.
#[derive(Debug)]
struct Broken {
    /// The maximum width's bits (unbounded: `None`).
    key: Option<u32>,
    /// The atoms the lines are of, when words wider than a line were split
    /// into characters; the prepared ones otherwise.
    split: Option<Vec<Atom>>,
    lines: Vec<LineBox>,
    /// The visual runs of its lines, resolved once for the paragraph when
    /// the text is first laid out.
    bidi: RefCell<Option<Rc<bidi::BidiLines>>>,
}

impl Broken {
    fn atoms<'a>(&'a self, p: &'a Prepared) -> &'a [Atom] {
        self.split.as_deref().unwrap_or(&p.atoms)
    }

    /// The paragraphs' bidi levels and its lines' visual runs, resolved
    /// once for this line layout.
    fn bidi(&self, p: &Prepared) -> Rc<bidi::BidiLines> {
        let mut cache = self.bidi.borrow_mut();
        Rc::clone(cache.get_or_insert_with(|| {
            let clamped = (p.max_lines > 0
                && self.lines.len() > p.max_lines as usize
                && p.ellipsize != EllipsizeMode::Clip)
                .then(|| p.max_lines as usize - 1);
            Rc::new(bidi::BidiLines::new(
                self.atoms(p),
                p.rtl,
                &self.lines,
                clamped,
            ))
        }))
    }
}

/// The widths a prepared text was broken at, few: a measure, a layout
/// and the baseline all take the same lines.
type LinesCache = Rc<RefCell<Vec<Rc<Broken>>>>;

/// What a prepared text that is an edit of another keeps of it: atoms
/// before `first` are the other's, and atoms from `new_after` on are its
/// atoms from `old_after` on, moved.
#[derive(Debug)]
struct Base {
    lines: LinesCache,
    first: usize,
    old_after: usize,
    new_after: usize,
}

/// A long text prepared recently: what an edit of it is compared with.
struct Recent {
    units: Vec<u16>,
    spans: Vec<(u32, u32, ResolvedTextStyle)>,
    attachments: Vec<(u32, AttachmentBox)>,
    atoms: Rc<[Atom]>,
    lines: LinesCache,
    indent: f32,
}

/// An attachment's width, top above the baseline and extent above and
/// below it.
type AttachmentBox = (f32, f32, f32, f32);

/// Texts at least this long (UTF-16 units) are kept for the edits after
/// them ([`Recent`]); shorter ones are prepared again whole, quickly.
const RECENT_MIN_UNITS: usize = 1024;

/// How many recent texts are kept ([`Recent`]), how many widths each
/// prepared text keeps lines at ([`LinesCache`]).
const RECENT: usize = 4;
const WIDTHS: usize = 4;

/// A piece of a line on its way to the runs.
struct Part {
    text: Rc<str>,
    style: u16,
    width: f32,
    kind: AtomKind,
    /// The synthetic word joiner of a span's horizontal padding.
    padding_glue: bool,
    /// Offset of its first character (not meaningful for the ellipsis).
    start: u32,
    /// Its slot in the layout's attachments.
    attachment: Option<usize>,
    /// The `…` of a truncated last line, which is drawn but belongs to no
    /// offset.
    ellipsis: bool,
    /// Synthetic U+200D at this piece's edges (`JOIN_START | JOIN_END`).
    join: u8,
}

impl Part {
    /// Its characters that CSS `word-spacing` widens.
    fn spaces(&self) -> usize {
        self.text
            .chars()
            .filter(|c| matches!(c, ' ' | '\u{a0}'))
            .count()
    }
}

impl From<&Atom> for Part {
    fn from(atom: &Atom) -> Self {
        Self {
            text: atom.text.clone(),
            style: atom.style,
            width: atom.width,
            kind: atom.kind,
            padding_glue: atom.padding_glue,
            start: atom.start,
            attachment: None,
            ellipsis: false,
            join: atom.join,
        }
    }
}

/// A logical part, or a slice of one at a bidi boundary, placed visually.
struct PositionedPart {
    part: Part,
    x: f32,
    level: unicode_bidi::Level,
    /// Logical piece and byte inside it, for restoring DOM and hit order.
    order: (usize, usize),
}

/// How much wider each space of a line gets to take up its `free` width. 0
/// for a line without spaces, and for one with a tab: `word-spacing` moves
/// the browser's tab stops too, and what tabs line up should stay so.
fn spread_per_space(line: &[PositionedPart], free: f32) -> f32 {
    let spaces: usize = line.iter().map(|p| p.part.spaces()).sum();
    if spaces == 0 || line.iter().any(|p| p.part.text.contains('\t')) {
        return 0.0;
    }
    free / spaces as f32
}

/// Number of extended grapheme clusters in `text`, segmented with
/// [`nsh_core::text_edit::next_cluster`] (the same boundaries
/// [`WebTextEngine::stops`] uses). CSS `letter-spacing` applies once per
/// typographic character unit (grapheme cluster), not once per Unicode
/// scalar value.
fn cluster_count(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    if text.is_ascii() {
        return text.len();
    }
    let mut at = 0;
    let mut count = 0;
    while at < text.len() {
        at = next_cluster(text, at);
        count += 1;
    }
    count
}

/// Advances one cluster from `pos` in `s`, returning `(next_byte, first_char, utf16_len)`.
///
/// Every code point that [`next_cluster`] joins onto a preceding base
/// (`extends`, regional indicators, ZWJ) is `>= U+0300` (UTF-8 lead byte
/// `>= 0xCC`). When the current character is not ZWJ and the following byte is
/// `< 0xCC` (or end of string), the cluster is that single scalar, avoiding
/// `next_cluster` and `encode_utf16` on plain ASCII and standalone BMP/CJK runs.
#[inline]
fn step_cluster(s: &str, pos: usize) -> Option<(usize, char, u32)> {
    let bytes = s.as_bytes();
    let &b = bytes.get(pos)?;
    if b < 0x80 && bytes.get(pos + 1).is_none_or(|&n| n < 0xCC) {
        return Some((pos + 1, b as char, 1));
    }
    let c = s[pos..].chars().next()?;
    let first_end = pos + c.len_utf8();
    if c != '\u{200D}' && bytes.get(first_end).is_none_or(|&n| n < 0xCC) {
        return Some((first_end, c, c.len_utf16() as u32));
    }
    let next = next_cluster(s, pos);
    if next <= first_end {
        return Some((first_end, c, c.len_utf16() as u32));
    }
    let len = u32::try_from(s[pos..next].encode_utf16().count()).unwrap_or(0);
    Some((next, c, len))
}

/// The end of the paragraph atom `from` is in: its break, or the end.
fn paragraph_end(atoms: &[Atom], from: usize) -> usize {
    atoms[from..]
        .iter()
        .position(|a| a.kind == AtomKind::Newline)
        .map_or(atoms.len(), |i| from + i)
}

/// The UTF-16 offsets of `text`'s synthetic padding glue
/// ([`AttributedText::is_padding_glue`]), in order. Empty without an empty
/// attachment, so ordinary text does not scan for joiners here.
fn padding_glue(text: &AttributedText) -> Vec<u32> {
    if !text.attachments.iter().any(|a| a.height <= Points::ZERO) {
        return Vec::new();
    }
    let mut at = 0;
    text.text
        .chars()
        .filter_map(|c| {
            let here = at;
            at += c.len_utf16() as u32;
            text.is_padding_glue(here, c).then_some(here)
        })
        .collect()
}

/// How many UTF-16 units `old` and `new` share at their start and, of the
/// rest, at their end, never splitting a surrogate pair.
fn common_ends(old: &[u16], new: &[u16]) -> (usize, usize) {
    let mut prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix > 0
        && (0xD800..0xDC00).contains(&new[prefix - 1])
        && prefix < new.len().min(old.len())
    {
        prefix -= 1;
    }
    let most = old.len().min(new.len()) - prefix;
    let mut suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(most)
        .take_while(|(a, b)| a == b)
        .count();
    if suffix > 0 && (0xDC00..0xE000).contains(&new[new.len() - suffix]) {
        suffix -= 1;
    }
    (prefix, suffix)
}

/// The characters of a run starting at `start` that are in `links`:
/// `(from, to, link)` in the run, each part in one innermost link.
fn link_parts(links: &[(u32, u32)], start: u32, text: &str) -> Vec<(u32, u32, u16)> {
    let end = start + text.encode_utf16().count() as u32;
    let mut cuts: Vec<u32> = links
        .iter()
        .flat_map(|&(s, e)| [s, e])
        .filter(|&b| b > start && b < end)
        .collect();
    cuts.push(start);
    cuts.push(end);
    cuts.sort_unstable();
    cuts.dedup();
    let mut parts: Vec<(u32, u32, u16)> = Vec::new();
    for pair in cuts.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let Some(link) = links
            .iter()
            .enumerate()
            .filter(|(_, (s, e))| from >= *s && from < *e)
            .min_by_key(|(_, (s, e))| e - s)
            .and_then(|(i, _)| u16::try_from(i).ok())
        else {
            continue;
        };
        match parts.last_mut() {
            Some(last) if last.1 == from - start && last.2 == link => last.1 = to - start,
            _ => parts.push((from - start, to - start, link)),
        }
    }
    parts
}

impl WebTextEngine {
    /// Cuts the characters `range` (UTF-16 offsets) of a text into atoms,
    /// measured: `range` starts and ends where atoms do, as the text's
    /// ends, its spans' and its pieces' (between which atoms are cut by
    /// the characters on either side alone) do.
    #[allow(
        clippy::too_many_arguments,
        reason = "the text, its spans, styles, attachments and glue are separate inputs"
    )]
    fn atomize(
        &self,
        out: &mut Vec<Atom>,
        units: &[u16],
        spans: &[nsh_core::TextSpan],
        styles: &[RunStyle],
        attachments: &FxHashMap<u32, AttachmentBox>,
        padding_glue: &[u32],
        range: Range<u32>,
    ) {
        let first_new = out.len();
        let empty: Rc<str> = Rc::from("");
        for (index, span) in spans.iter().enumerate() {
            if styles.get(index).is_none() {
                break;
            }
            let index = index as u16;
            let start = (span.start.max(range.start)) as usize;
            let end = (span.end.min(range.end) as usize).min(units.len());
            if start >= end {
                continue;
            }
            let s = String::from_utf16_lossy(&units[start..end]);
            let mut at = start as u32;
            let mut word_byte: Option<usize> = None;
            let mut word_start = at;
            let push = |atoms: &mut Vec<Atom>, text: &str, kind, start, end| {
                let (width, text) = match kind {
                    // Measured in one batch once every atom in `range` is cut.
                    AtomKind::Text | AtomKind::Space => (0.0, Rc::from(text)),
                    // Its placeholder's room on the line.
                    AtomKind::Attachment(w, ..) => (w, Rc::clone(&empty)),
                    AtomKind::Newline => (0.0, Rc::clone(&empty)),
                };
                let join = if kind == AtomKind::Text {
                    let start_bit = if joining::joins_across(units, start as usize) {
                        JOIN_START
                    } else {
                        0
                    };
                    let end_bit = if joining::joins_across(units, end as usize) {
                        JOIN_END
                    } else {
                        0
                    };
                    start_bit | end_bit
                } else {
                    0
                };
                atoms.push(Atom {
                    text,
                    style: index,
                    width,
                    kind,
                    padding_glue: false,
                    start,
                    end,
                    in_wide_word: false,
                    join,
                });
            };
            // Walk by extended grapheme clusters (with a byte fast path on
            // ASCII and standalone scalars) so CJK base characters stay joined
            // with trailing combining marks or variation selectors.
            let mut pos = 0;
            while let Some((next, c, len)) = step_cluster(&s, pos) {
                let single = next - pos == c.len_utf8();
                let attachment = (single && c == OBJECT)
                    .then(|| attachments.get(&at))
                    .flatten();
                let newline = c == '\n';
                let space = single && (c == ' ' || c == '\t');
                let cjk = wrap::is_cjk(c);
                // Isolated, so measuring and drawing can drop exactly this
                // zero-width atom while a word joiner the text owns stays
                // in its word.
                let glue = single && c == '\u{2060}' && padding_glue.binary_search(&at).is_ok();
                if newline || space || cjk || attachment.is_some() || glue {
                    if let Some(wb) = word_byte.take() {
                        push(out, &s[wb..pos], AtomKind::Text, word_start, at);
                    }
                    if newline {
                        push(out, "", AtomKind::Newline, at, at + len);
                        pos = next;
                    } else if let Some(&(w, top, up, down)) = attachment {
                        push(
                            out,
                            "",
                            AtomKind::Attachment(w, top, up, down),
                            at,
                            at + len,
                        );
                        pos = next;
                    } else if cjk || glue {
                        push(out, &s[pos..next], AtomKind::Text, at, at + len);
                        if glue && let Some(atom) = out.last_mut() {
                            atom.padding_glue = true;
                            atom.join = 0;
                        }
                        pos = next;
                    } else {
                        // A run of spaces is one atom.
                        let space_byte = pos;
                        let mut end = at + len;
                        pos = next;
                        while let Some((peek_next, pc, _)) = step_cluster(&s, pos) {
                            if peek_next - pos != 1 || (pc != ' ' && pc != '\t') {
                                break;
                            }
                            end += 1;
                            pos = peek_next;
                        }
                        push(out, &s[space_byte..pos], AtomKind::Space, at, end);
                        at = end;
                        continue;
                    }
                    at += len;
                } else {
                    if word_byte.is_none() {
                        word_byte = Some(pos);
                        word_start = at;
                    }
                    at += len;
                    pos = next;
                    // A hyphen ends a word (the line may break after it).
                    if single
                        && c == '-'
                        && s.as_bytes().get(pos).is_some_and(|&b| {
                            if b < 0x80 {
                                b.is_ascii_alphanumeric()
                            } else {
                                s[pos..].chars().next().is_some_and(char::is_alphanumeric)
                            }
                        })
                        && let Some(wb) = word_byte.take()
                    {
                        push(out, &s[wb..pos], AtomKind::Text, word_start, at);
                    }
                }
            }
            if let Some(wb) = word_byte {
                push(out, &s[wb..], AtomKind::Text, word_start, at);
            }
        }
        self.measure_atoms_subset(styles, &mut out[first_new..], None);
    }

    /// `units` as an edit of a long text prepared recently ([`Recent`]):
    /// its atoms, the other's outside the characters the edit changed (with
    /// the words they touch) and new ones for those, measured, and what its
    /// lines can reuse. `None` when no recent text has its spans, styles and
    /// attachments outside the edit.
    fn edit_of_recent(
        &self,
        units: &[u16],
        text: &AttributedText,
        attachments: &[(u32, AttachmentBox)],
        styles: &[RunStyle],
        padding_glue: &[u32],
        indent: f32,
    ) -> Option<(Rc<[Atom]>, Option<Base>)> {
        if units.len() < RECENT_MIN_UNITS
            || !text
                .spans
                .windows(2)
                .all(|w| w[0].start <= w[0].end && w[0].end <= w[1].start)
        {
            return None;
        }
        let mut recent = self.recent.borrow_mut();
        // The one sharing the most with it, at either end.
        let (index, prefix, suffix) = recent
            .iter()
            .enumerate()
            .filter(|(_, r)| r.indent == indent)
            .map(|(i, r)| {
                let (p, s) = common_ends(&r.units, units);
                (i, p, s)
            })
            .max_by_key(|&(_, p, s)| p + s)?;
        if (prefix + suffix) * 2 < units.len() {
            return None;
        }
        let old = recent.remove(index);
        drop(recent);
        let atoms = &old.atoms;
        let old_len = old.units.len() as u32;
        let new_len = units.len() as u32;
        let (prefix, suffix) = (prefix as u32, suffix as u32);
        let old_end = old_len - suffix;
        let delta = i64::from(new_len) - i64::from(old_len);
        let moved = |at: u32| (i64::from(at) + delta) as u32;
        // From the first atom the edit touches (a word typed on grows, or
        // an atom before the edit whose cursive edge join changes across
        // any intervening transparent marks) to the first one after the
        // edit and any transparent marks following it.
        let mut join_prefix = prefix as usize;
        while let Some((prev, c)) = joining::prev_char(units, join_prefix) {
            if joining::joining_type(c) != JoiningType::Transparent {
                break;
            }
            join_prefix = prev;
        }
        let join_prefix = join_prefix as u32;
        let mut join_old_end = old_end as usize;
        while let Some((next, c)) = joining::next_char(&old.units, join_old_end) {
            if joining::joining_type(c) != JoiningType::Transparent {
                break;
            }
            join_old_end = next;
        }
        let join_old_end = join_old_end as u32;
        let first = atoms.partition_point(|a| a.end < join_prefix);
        let from = atoms
            .get(first)
            .map_or(join_prefix, |a| a.start.min(join_prefix));
        let old_after = atoms.partition_point(|a| a.start <= join_old_end);
        let old_to = atoms.get(old_after).map_or(old_len, |a| a.start);
        let to = moved(old_to);
        // Spans, styles and attachments the same before `from` and after
        // `to` (moved).
        let new_spans: Vec<(u32, u32, ResolvedTextStyle)> = text
            .spans
            .iter()
            .map(|s| (s.start, s.end, s.style))
            .collect();
        let clamp = |(start, end, style): (u32, u32, ResolvedTextStyle), len: u32| {
            (start, end.min(len), style)
        };
        let before = |spans: &[(u32, u32, ResolvedTextStyle)], len| {
            spans
                .iter()
                .map(move |&s| clamp(s, len))
                .filter(|&(start, ..)| start < from)
                // A span ending at `from` ends an atom there.
                .map(|(start, end, style)| (start, end.min(from), end > from, style))
                .collect::<Vec<_>>()
        };
        if before(&old.spans, old_len) != before(&new_spans, new_len)
            || old.spans.first().map(|s| s.2) != new_spans.first().map(|s| s.2)
        {
            return None;
        }
        let after_old: Vec<_> = old
            .spans
            .iter()
            .map(|&s| clamp(s, old_len))
            .enumerate()
            .filter(|&(_, (_, end, _))| end > old_to)
            .collect();
        let after_new: Vec<_> = new_spans
            .iter()
            .map(|&s| clamp(s, new_len))
            .enumerate()
            .filter(|&(_, (_, end, _))| end > to)
            .collect();
        if after_old.len() != after_new.len()
            || !after_old.iter().zip(&after_new).all(|(o, n)| {
                let ((_, (os, oe, ostyle)), (_, (ns, ne, nstyle))) = (o, n);
                // A span starting at `to` starts an atom there.
                ostyle == nstyle
                    && moved(*oe) == *ne
                    && moved(*os).max(to) == (*ns).max(to)
                    && (*os < old_to) == (*ns < to)
            })
        {
            return None;
        }
        // Atoms after the edit take the style of the same span moved.
        let style_shift = match (after_old.first(), after_new.first()) {
            (Some((o, _)), Some((n, _))) => *n as i64 - *o as i64,
            _ => 0,
        };
        let attachments_before =
            |list: &[(u32, AttachmentBox)]| list.iter().take_while(|a| a.0 < from).count();
        let old_before = attachments_before(&old.attachments);
        if old.attachments[..old_before] != attachments[..attachments_before(attachments)]
            || !old
                .attachments
                .iter()
                .filter(|a| a.0 >= old_to)
                .map(|&(i, b)| (moved(i), b))
                .eq(attachments.iter().filter(|a| a.0 >= to).copied())
        {
            return None;
        }
        let mut edited = Vec::with_capacity(atoms.len() + 8);
        edited.extend_from_slice(&atoms[..first]);
        let map: FxHashMap<u32, AttachmentBox> = attachments
            .iter()
            .filter(|a| (from..to).contains(&a.0))
            .copied()
            .collect();
        self.atomize(
            &mut edited,
            units,
            &text.spans,
            styles,
            &map,
            padding_glue,
            from..to,
        );
        let new_after = edited.len();
        edited.extend(atoms[old_after..].iter().map(|a| Atom {
            start: moved(a.start),
            end: moved(a.end),
            style: (i64::from(a.style) + style_shift) as u16,
            ..a.clone()
        }));
        Some((
            edited.into(),
            Some(Base {
                lines: Rc::clone(&old.lines),
                first,
                old_after,
                new_after,
            }),
        ))
    }

    /// Lines of `p` at `max_width` (unbounded: `None`), kept with it: a
    /// measure, the baseline and the layout at one width break it once.
    fn break_lines(&self, p: &Prepared, max_width: Option<f32>) -> Rc<Broken> {
        let max = if p.no_wrap { None } else { max_width };
        let key = max.map(f32::to_bits);
        if let Some(broken) = p.lines.borrow().iter().find(|b| b.key == key) {
            return Rc::clone(broken);
        }
        let wide = max.map_or_else(Vec::new, |max| wrap::wide_words(&p.atoms, max));
        let broken = Rc::new(if !wide.is_empty() {
            self.break_split(p, max, key, &wide)
        } else {
            Broken {
                key,
                split: None,
                lines: Self::break_atoms(p, max, key),
                bidi: RefCell::new(None),
            }
        });
        let mut lines = p.lines.borrow_mut();
        if lines.len() >= WIDTHS {
            lines.remove(0);
        }
        lines.push(Rc::clone(&broken));
        broken
    }

    /// The lines of `p`'s atoms as they are (no word wider than a line):
    /// of an edit, the lines of the text it edits up to the first one the
    /// edit can change and from the first one that starts on the text
    /// after it as it started there before, and only those between broken
    /// again.
    fn break_atoms(p: &Prepared, max: Option<f32>, key: Option<u32>) -> Vec<LineBox> {
        let atoms = &p.atoms[..];
        // An empty text has no paragraph whose first line could start in.
        let indent = if atoms.is_empty() { 0.0 } else { p.indent };
        let old = p.base.as_ref().and_then(|base| {
            let lines = base.lines.borrow();
            let old = lines.iter().find(|b| b.key == key && b.split.is_none())?;
            Some((base, Rc::clone(old)))
        });
        let Some((base, old)) = old else {
            let filled = wrap::fill_from(atoms, max, indent, 0, |_| false);
            return Self::line_boxes(p, atoms, &filled);
        };
        // Lines that looked at nothing from the first changed atom on.
        let keep = old.lines.partition_point(|l| l.next < base.first);
        let from = old.lines.get(keep).map_or(0, |l| l.start);
        let shift = |i: usize| (i + base.new_after).wrapping_sub(base.old_after);
        // A line starting on the moved atoms (after the one before them,
        // which an empty line takes its height from) as one did before:
        // the lines from there are the ones before, moved.
        let resume = |start: usize| -> Option<usize> {
            if start <= base.new_after {
                return None;
            }
            let old_start = (start + base.old_after).checked_sub(base.new_after)?;
            let i = old.lines[keep..].partition_point(|l| l.start < old_start) + keep;
            (old.lines.get(i)?.start == old_start).then_some(i)
        };
        let filled = wrap::fill_from(atoms, max, indent, from, |start| resume(start).is_some());
        let mut lines = Vec::with_capacity(old.lines.len() + filled.lines.len());
        lines.extend_from_slice(&old.lines[..keep]);
        lines.extend(Self::line_boxes(p, atoms, &filled));
        if let Some(i) = filled.stopped.and_then(resume) {
            lines.extend(old.lines[i..].iter().map(|l| LineBox {
                start: shift(l.start),
                end: shift(l.end),
                next: shift(l.next),
                ..*l
            }));
        }
        lines
    }

    /// The longest prefix or suffix of a boundary atom that fits. Wide words
    /// already split into single clusters need no further measurements.
    /// `suffix_from` excludes bytes already kept by a prefix in this atom.
    fn fit_edge(
        &self,
        atom: &Atom,
        run: &RunStyle,
        room: f32,
        suffix_from: Option<usize>,
    ) -> Option<Part> {
        if atom.kind != AtomKind::Text || atom.in_wide_word {
            return None;
        }
        let s = &*atom.text;
        let mut ends = Vec::new();
        let suffix = suffix_from.is_some();
        let mut pos = suffix_from.unwrap_or(0);
        if pos > 0 {
            ends.push(pos);
        }
        while let Some((next, _, _)) = step_cluster(s, pos) {
            if next == s.len() {
                break;
            }
            ends.push(next);
            pos = next;
        }
        // Search shortest first in either direction. Negative tracking can
        // make a longer fragment narrower, so check those longest first.
        if suffix {
            ends.reverse();
        }
        let fragment = |at| {
            if suffix {
                s[at..].trim_start()
            } else {
                s[..at].trim_end()
            }
        };
        let fragment_join = |at: usize, frag: &str| -> u8 {
            if frag.is_empty() {
                return 0;
            }
            if suffix {
                if frag.len() == s.len() - at {
                    atom.join & JOIN_END
                } else {
                    0
                }
            } else {
                atom.join & JOIN_START
            }
        };
        let fits = |&at: &usize| {
            let frag = fragment(at);
            self.run_width(run, frag, fragment_join(at, frag)) <= room + 0.01
        };
        let &at = if ends.len() > 16 && run.style.letter_spacing.0 >= 0.0 {
            ends[..ends.partition_point(fits)].last()
        } else {
            ends.iter().rfind(|at| fits(at))
        }?;
        let text = fragment(at);
        if text.is_empty() {
            return None;
        }
        let join = fragment_join(at, text);
        let mut part = Part::from(atom);
        if suffix {
            part.start = atom.end - text.encode_utf16().count() as u32;
        }
        part.text = text.into();
        part.join = join;
        part.width = self.run_width(run, text, join);
        Some(part)
    }

    /// Keep only the visible edges. As on the terminal, the middle cut
    /// gives the prefix half the advance and the suffix the room left.
    fn clamped_parts(&self, atoms: &[Atom], p: &Prepared, available: f32) -> Vec<Part> {
        let style = atoms.last().map_or(0, |a| a.style);
        let ellipsis = self.run_width(&p.styles[style as usize], "…", 0);
        let budget = available - ellipsis;
        let mut pieces = Vec::new();
        let mut used = 0.0;
        let mut left: usize = 0;
        let mut prefix_bytes = 0;
        let edge_part = |atom: &Atom, clear: u8| -> Part {
            let mut part = Part::from(atom);
            if part.kind == AtomKind::Text && part.join & clear != 0 {
                part.join &= !clear;
                part.width = self.run_width(&p.styles[part.style as usize], &part.text, part.join);
            }
            part
        };
        if p.ellipsize != EllipsizeMode::Head {
            let limit = if p.ellipsize == EllipsizeMode::Middle {
                budget / 2.0
            } else {
                budget
            };
            let mut prefix_atoms: Vec<usize> = Vec::new();
            for (i, atom) in atoms.iter().enumerate() {
                let first_on_line = pieces.is_empty();
                let candidate = if first_on_line {
                    edge_part(atom, JOIN_START)
                } else {
                    Part::from(atom)
                };
                if used + candidate.width > limit + 0.01 {
                    let mut edge_atom = atom.clone();
                    if first_on_line {
                        edge_atom.join &= !JOIN_START;
                    }
                    if let Some(part) = self.fit_edge(
                        &edge_atom,
                        &p.styles[edge_atom.style as usize],
                        limit - used,
                        None,
                    ) {
                        used += part.width;
                        prefix_bytes = part.text.len();
                        pieces.push(part);
                        prefix_atoms.push(i);
                    }
                    break;
                }
                used += candidate.width;
                pieces.push(candidate);
                prefix_atoms.push(i);
                left = i + 1;
            }
            while let Some(space) = pieces.pop_if(|p| p.kind == AtomKind::Space) {
                used -= space.width;
                prefix_atoms.pop();
            }
            // Nothing follows the prefix before `…`: drop any trailing joiner,
            // trimming atoms until the unjoined final form fits in `limit`.
            while let Some(last) = pieces.last_mut()
                && last.join & JOIN_END != 0
            {
                let unjoined = last.join & !JOIN_END;
                let w = self.run_width(&p.styles[last.style as usize], &last.text, unjoined);
                if used - last.width + w <= limit + 0.01 {
                    used = used - last.width + w;
                    last.join = unjoined;
                    last.width = w;
                    break;
                }
                let popped = pieces.pop().unwrap();
                used -= popped.width;
                let atom_idx = prefix_atoms.pop().unwrap();
                left = atom_idx;
                let mut edge_atom = atoms[atom_idx].clone();
                if pieces.is_empty() {
                    edge_atom.join &= !JOIN_START;
                }
                if let Some(part) = self.fit_edge(
                    &edge_atom,
                    &p.styles[edge_atom.style as usize],
                    limit - used,
                    None,
                ) {
                    used += part.width;
                    prefix_bytes = part.text.len();
                    pieces.push(part);
                    prefix_atoms.push(atom_idx);
                    break;
                }
                while let Some(space) = pieces.pop_if(|p| p.kind == AtomKind::Space) {
                    used -= space.width;
                    prefix_atoms.pop();
                }
            }
            if pieces.is_empty() {
                prefix_bytes = 0;
            }
        }
        pieces.push(Part {
            text: "…".into(),
            style,
            width: ellipsis,
            kind: AtomKind::Text,
            padding_glue: false,
            start: 0,
            attachment: None,
            ellipsis: true,
            join: 0,
        });
        if p.ellipsize != EllipsizeMode::Tail {
            let first = pieces.len();
            let mut suffix_atoms: Vec<(usize, usize)> = Vec::new();
            for (i, atom) in atoms[left..].iter().enumerate().rev() {
                // The two cuts can fall inside the same word. Never repeat
                // its prefix, even when only a hard break forced the clamp.
                let from = if i == 0 { prefix_bytes } else { 0 };
                let last_on_line = pieces.len() == first;
                let candidate = if last_on_line {
                    edge_part(atom, JOIN_END)
                } else {
                    Part::from(atom)
                };
                if from > 0 || used + candidate.width > budget + 0.01 {
                    let mut edge_atom = atom.clone();
                    if last_on_line {
                        edge_atom.join &= !JOIN_END;
                    }
                    if let Some(part) = self.fit_edge(
                        &edge_atom,
                        &p.styles[edge_atom.style as usize],
                        budget - used,
                        Some(from),
                    ) {
                        used += part.width;
                        suffix_atoms.push((left + i, from));
                        pieces.push(part);
                    }
                    break;
                }
                used += candidate.width;
                suffix_atoms.push((left + i, from));
                pieces.push(candidate);
            }
            while let Some(space) = pieces.pop_if(|p| p.kind == AtomKind::Space) {
                used -= space.width;
                suffix_atoms.pop();
            }
            pieces[first..].reverse();
            suffix_atoms.reverse();
            // Nothing precedes the suffix after `…`: drop any leading joiner,
            // trimming atoms until the unjoined initial form fits in `budget`.
            while let Some(head) = pieces.get_mut(first)
                && head.join & JOIN_START != 0
            {
                let unjoined = head.join & !JOIN_START;
                let w = self.run_width(&p.styles[head.style as usize], &head.text, unjoined);
                if used - head.width + w <= budget + 0.01 {
                    head.join = unjoined;
                    head.width = w;
                    break;
                }
                let removed = pieces.remove(first);
                used -= removed.width;
                let (atom_idx, from) = suffix_atoms.remove(0);
                let mut edge_atom = atoms[atom_idx].clone();
                if pieces.len() == first {
                    edge_atom.join &= !JOIN_END;
                }
                if let Some(part) = self.fit_edge(
                    &edge_atom,
                    &p.styles[edge_atom.style as usize],
                    budget - used,
                    Some(from),
                ) {
                    pieces.insert(first, part);
                    suffix_atoms.insert(0, (atom_idx, from));
                    break;
                }
                while pieces.get(first).is_some_and(|p| p.kind == AtomKind::Space) {
                    let space = pieces.remove(first);
                    used -= space.width;
                    suffix_atoms.remove(0);
                }
            }
        }
        pieces
    }

    /// Greedy line filling for split wide words that contain cursive edge
    /// joiners: line breaks account for the unjoined width of the first and
    /// last pieces once `layout` strips edge joiners at line boundaries.
    fn fill_joined_lines(&self, p: &Prepared, atoms: &[Atom], max: f32) -> wrap::Filled {
        let edge_width = |idx: usize, clear: u8| -> f32 {
            let atom = &atoms[idx];
            if atom.kind != AtomKind::Text || atom.join & clear == 0 {
                atom.width
            } else {
                self.run_width(
                    &p.styles[atom.style as usize],
                    &atom.text,
                    atom.join & !clear,
                )
            }
        };
        let drawn_line_width = |start: usize, end: usize| -> f32 {
            let Some(rel) = atoms[start..end]
                .iter()
                .rposition(|a| a.kind != AtomKind::Space)
            else {
                return 0.0;
            };
            let last = start + rel;
            if last == start {
                edge_width(start, JOIN_START | JOIN_END)
            } else {
                let middle: f32 = atoms[start + 1..last].iter().map(|a| a.width).sum();
                edge_width(start, JOIN_START) + middle + edge_width(last, JOIN_END)
            }
        };
        let line_indent = |start: usize| -> f32 {
            let first = start == 0
                || atoms
                    .get(start - 1)
                    .is_some_and(|a| a.kind == AtomKind::Newline);
            if first { p.indent } else { 0.0 }
        };
        let mut filled = wrap::Filled {
            lines: Vec::new(),
            next: Vec::new(),
            stopped: None,
        };
        let mut start = 0;
        let mut interior_advance = 0.0f32;
        let mut indent = line_indent(start);
        let mut limit = (max - indent).max(0.0);
        let mut i = 0;
        while i < atoms.len() {
            let atom = &atoms[i];
            match atom.kind {
                AtomKind::Newline => {
                    filled.lines.push(wrap::Line {
                        start,
                        end: i,
                        width: drawn_line_width(start, i),
                        indent,
                    });
                    filled.next.push(i);
                    start = i + 1;
                    interior_advance = 0.0;
                    indent = line_indent(start);
                    limit = (max - indent).max(0.0);
                }
                AtomKind::Space => {
                    interior_advance += if i == start {
                        edge_width(start, JOIN_START)
                    } else {
                        atom.width
                    };
                }
                AtomKind::Text | AtomKind::Attachment(..) => {
                    let cand = if i == start {
                        edge_width(start, JOIN_START | JOIN_END)
                    } else {
                        interior_advance + edge_width(i, JOIN_END)
                    };
                    if start < i && cand > limit + 0.01 {
                        let pick = (start + 1..=i)
                            .rev()
                            .find(|&j| {
                                wrap::breaks_between(&atoms[j - 1], &atoms[j])
                                    && drawn_line_width(start, j) <= limit + 0.01
                            })
                            .or_else(|| {
                                (start + 1..=i).rev().find(|&j| {
                                    wrap::cut_between(&atoms[j - 1], &atoms[j])
                                        && drawn_line_width(start, j) <= limit + 0.01
                                })
                            })
                            .or_else(|| {
                                (start + 1..=i)
                                    .find(|&j| wrap::breaks_between(&atoms[j - 1], &atoms[j]))
                            })
                            .or_else(|| {
                                (start + 1..=i)
                                    .find(|&j| wrap::cut_between(&atoms[j - 1], &atoms[j]))
                            });
                        if let Some(at) = pick {
                            filled.lines.push(wrap::Line {
                                start,
                                end: at,
                                width: drawn_line_width(start, at),
                                indent,
                            });
                            filled.next.push(i);
                            start = at;
                            interior_advance = 0.0;
                            indent = line_indent(start);
                            limit = (max - indent).max(0.0);
                            i = at;
                            continue;
                        }
                    }
                    interior_advance += if i == start {
                        edge_width(start, JOIN_START)
                    } else {
                        atom.width
                    };
                }
            }
            i += 1;
        }
        filled.lines.push(wrap::Line {
            start,
            end: atoms.len(),
            width: drawn_line_width(start, atoms.len()),
            indent,
        });
        filled.next.push(atoms.len());
        filled
    }

    /// The lines of `p` with its words wider than a line (`wide`, ranges
    /// of atoms) split into characters.
    fn break_split(
        &self,
        p: &Prepared,
        max: Option<f32>,
        key: Option<u32>,
        wide: &[Range<usize>],
    ) -> Broken {
        // Words wider than a line are split into characters first.
        let mut atoms: Vec<Atom> = Vec::with_capacity(p.atoms.len());
        let mut split_indices: Vec<usize> = Vec::new();
        let mut wide = wide.iter().peekable();
        for (i, atom) in p.atoms.iter().enumerate() {
            while wide.next_if(|w| w.end <= i).is_some() {}
            match wide.peek() {
                Some(w) if w.contains(&i) => {
                    let mut at = atom.start;
                    let mut from = 0;
                    // By cluster: a caret never stands inside one.
                    while from < atom.text.len() {
                        let to = next_cluster(&atom.text, from);
                        let (Some(cluster), true) = (atom.text.get(from..to), to > from) else {
                            break;
                        };
                        let len = u32::try_from(cluster.encode_utf16().count()).unwrap_or(0);
                        let join = if atom.padding_glue {
                            0
                        } else {
                            joining::slice_join(&atom.text, atom.join, from..to)
                        };
                        split_indices.push(atoms.len());
                        atoms.push(Atom {
                            width: 0.0,
                            text: cluster.into(),
                            style: atom.style,
                            kind: AtomKind::Text,
                            padding_glue: atom.padding_glue,
                            start: at,
                            end: at + len,
                            in_wide_word: true,
                            join,
                        });
                        at += len;
                        from = to;
                    }
                }
                _ => atoms.push(atom.clone()),
            }
        }
        self.measure_atoms_subset(&p.styles, &mut atoms, Some(&split_indices));
        let filled = match max {
            Some(max) if atoms.iter().any(|a| a.join != 0) => {
                self.fill_joined_lines(p, &atoms, max)
            }
            _ => wrap::fill_from(&atoms, max, p.indent, 0, |_| false),
        };
        let lines = Self::line_boxes(p, &atoms, &filled);
        Broken {
            key,
            split: Some(atoms),
            lines,
            bidi: RefCell::new(None),
        }
    }

    /// The boxes of filled lines: their heights and baselines, from the
    /// metrics of the styles on each (of the previous atom's style for an
    /// empty line).
    fn line_boxes(p: &Prepared, atoms: &[Atom], filled: &wrap::Filled) -> Vec<LineBox> {
        filled
            .lines
            .iter()
            .zip(&filled.next)
            .map(|(line, &next)| {
                let end = line.end;
                let mut height = 0.0f32;
                let mut above = 0.0f32;
                // Below the baseline, and whether an attachment reaches below
                // it or above the text (the line is then as tall as its
                // extents, as a replaced inline box grows a CSS line; lines
                // of attachments on the baseline that fit keep their height).
                let mut below = 0.0f32;
                let mut reaches_below = false;
                let mut text_above = 0.0f32;
                let mut attachment_above = 0.0f32;
                let range = if line.start < end {
                    line.start..end
                } else {
                    end.saturating_sub(1)..end.min(atoms.len())
                };
                // A run whose baseline is shifted (`verticalAlign` on a
                // span) moves its box with it, and the line holds it as it
                // holds an attachment.
                let mut shifted = false;
                for atom in &atoms[range] {
                    let s = &p.styles[atom.style as usize];
                    let (h, lead) = s.line();
                    let shift = match atom.kind {
                        AtomKind::Attachment(..) => 0.0,
                        _ => s.style.baseline_shift.0,
                    };
                    shifted |= shift != 0.0;
                    height = height.max(h);
                    above = above.max(lead + s.ascent + shift);
                    text_above = text_above.max(lead + s.ascent);
                    below = below.max(h - lead - s.ascent - shift);
                    if let AtomKind::Attachment(_, _, up, down) = atom.kind {
                        above = above.max(up);
                        attachment_above = attachment_above.max(up);
                        height = height.max(up + down);
                        below = below.max(down);
                        reaches_below |= down > 0.0;
                    }
                }
                if reaches_below || attachment_above > text_above || shifted {
                    height = height.max(above + below);
                }
                if height == 0.0 && !p.styles.is_empty() {
                    let s = &p.styles[0];
                    let (h, lead) = s.line();
                    height = h;
                    above = lead + s.ascent;
                }
                LineBox {
                    start: line.start,
                    end,
                    next,
                    width: line.width,
                    indent: line.indent,
                    height,
                    above,
                }
            })
            .collect()
    }
}

impl WebTextEngine {
    /// The text as `prepare`, with the first line of each paragraph
    /// `indent` in from its leading edge (`textIndent`).
    fn prepare_options(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        indent: f32,
    ) -> Prepared {
        let mut styles: Vec<RunStyle> = Vec::with_capacity(text.spans.len());
        // UTF-16 offset -> attachment: width, top above the baseline,
        // extent above and below it.
        let mut attachments: Vec<(u32, AttachmentBox)> = text
            .attachments
            .iter()
            .map(|a| {
                let font = if alignments.get(a.index) == nsh_core::VerticalAlign::Baseline {
                    nsh_core::FontExtent::default()
                } else {
                    let style = text
                        .span_at(a.index)
                        .map_or_else(Default::default, |s| s.style);
                    let css: Arc<str> = css_font(&style).into();
                    let size = style.font_size.0;
                    let (ascent, descent) = self.metrics(&css, size);
                    nsh_core::FontExtent::new(
                        Points(ascent),
                        Points(descent),
                        Points(self.x_height(&css, size)),
                    )
                };
                let (up, down) = alignments.extent(a, font);
                (
                    a.index,
                    (a.width.0, alignments.ascent(a, font).0, up.0, down.0),
                )
            })
            .collect();
        attachments.sort_by_key(|&(index, _)| index);
        let units: Vec<u16> = text.text.encode_utf16().collect();
        for span in &text.spans {
            let style = span.style;
            let font: Arc<str> = css_font(&style).into();
            let numeric: Option<Arc<str>> =
                font_variant_numeric(style.font_variant).map(Into::into);
            let (ascent, descent) = self.metrics(&font, style.font_size.0);
            styles.push(RunStyle {
                style,
                font,
                numeric,
                ascent,
                descent,
            });
        }
        let padding_glue = padding_glue(text);
        let edit = self.edit_of_recent(&units, text, &attachments, &styles, &padding_glue, indent);
        let (atoms, base) = match edit {
            Some(edit) => edit,
            None => {
                let mut atoms = Vec::new();
                let attachments = attachments.iter().copied().collect();
                self.atomize(
                    &mut atoms,
                    &units,
                    &text.spans,
                    &styles,
                    &attachments,
                    &padding_glue,
                    0..units.len() as u32,
                );
                (atoms.into(), None)
            }
        };
        let lines = LinesCache::default();
        if units.len() >= RECENT_MIN_UNITS {
            let mut recent = self.recent.borrow_mut();
            if recent.len() >= RECENT {
                recent.remove(0);
            }
            recent.push(Recent {
                units,
                spans: text
                    .spans
                    .iter()
                    .map(|s| (s.start, s.end, s.style))
                    .collect(),
                attachments,
                atoms: Rc::clone(&atoms),
                lines: Rc::clone(&lines),
                indent,
            });
        }
        if styles.is_empty() {
            // An empty text has no spans: its line is its own style's, as
            // tall as the line that fills in.
            let style = text.paragraph_strut_or_first();
            let font: Arc<str> = css_font(&style).into();
            let (ascent, descent) = self.metrics(&font, style.font_size.0);
            styles.push(RunStyle {
                style,
                font,
                numeric: None,
                ascent,
                descent,
            });
        }
        Prepared {
            atoms,
            lines,
            base,
            styles: styles.into(),
            align: text.align,
            max_lines: text.max_lines,
            ellipsize: text.ellipsize,
            no_wrap: text.no_wrap,
            rtl: text.writing_direction.unwrap_or(text.rtl),
            indent,
            links: text.links.iter().map(|l| (l.start, l.end)).collect(),
        }
    }
}

impl TextEngine for WebTextEngine {
    type Prepared = Prepared;

    fn prepare(&self, text: &AttributedText) -> Prepared {
        self.prepare_options(text, &nsh_core::AttachmentAlignments::default(), 0.0)
    }

    fn prepare_aligned(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> Prepared {
        self.prepare_options(text, alignments, 0.0)
    }

    fn prepare_with(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        options: &nsh_core::TextOptions,
    ) -> Prepared {
        self.prepare_options(
            text,
            alignments,
            options.indent.map_or(0.0, |indent| indent.0),
        )
    }

    fn measure(&self, prepared: &Prepared, max_width: Option<Points>) -> Size<Points> {
        let max_width = max_width.map(|m| m.0);
        let broken = self.break_lines(prepared, max_width);
        let lines = &broken.lines;
        let shown = match prepared.max_lines {
            0 => lines.len(),
            n => lines.len().min(n as usize),
        };
        let lines = &lines[..shown];
        let mut width = lines.iter().fold(0.0f32, |w, l| w.max(l.width + l.indent));
        // A clamp's last line inside its paragraph holds the rest of it,
        // cut at the box (`layout`). One that ends its paragraph (lines
        // follow after a break, the only way lines end without a width)
        // is whole, but `layout` still ends it with an ellipsis: the box
        // has room for it, or the ellipsis would cut into the line's own
        // words.
        if shown < broken.lines.len()
            && prepared.ellipsize != EllipsizeMode::Clip
            && let Some(last) = lines.last()
        {
            let atoms = broken.atoms(prepared);
            if let Some(max) = max_width
                && atoms
                    .get(last.end)
                    .is_some_and(|a| a.kind != AtomKind::Newline)
            {
                width = max;
            } else {
                let style = last
                    .end
                    .checked_sub(1)
                    .and_then(|i| atoms.get(i))
                    .map_or(0, |a| a.style);
                let ellipsis = self.run_width(&prepared.styles[style as usize], "…", 0);
                width = width.max(last.width + last.indent + ellipsis);
            }
        }
        let height: f32 = lines.iter().map(|l| l.height).sum();
        let width = match max_width {
            Some(max) => width.min(max),
            None => width,
        };
        // The width rounds up so a measured width never wraps the text when
        // laid out at it. The height stays exact, as on the other backends:
        // a fractional line height stacks like a View of that height, and
        // layout snaps the final edges to device pixels (rounding up per
        // label added up to a point per label).
        Size::new(Points(width.ceil()), Points(height))
    }

    fn first_baseline(&self, prepared: &Prepared, width: Points) -> Option<Points> {
        // `layout` puts the first line's baseline its tallest ascent (with
        // half-leading) below the top.
        self.break_lines(prepared, Some(width.0))
            .lines
            .first()
            .map(|line| Points(line.above))
    }

    fn layout(&self, prepared: &Prepared, size: Size<Points>) -> TextLayout {
        let broken = self.break_lines(prepared, Some(size.width.0));
        let atoms = broken.atoms(prepared);
        // Plain LTR text keeps its logical order; only text with an RTL
        // character or bidi control asks for the paragraph's levels.
        let bidi = if !prepared.rtl && atoms.iter().all(|a| a.text.is_ascii()) {
            None
        } else {
            Some(broken.bidi(prepared))
        };
        let mut lines = &broken.lines[..];
        let mut truncated = false;
        if prepared.max_lines > 0 && lines.len() > prepared.max_lines as usize {
            lines = &lines[..prepared.max_lines as usize];
            truncated = true;
        }
        let styles = prepared.styles.clone();
        let mut runs: Vec<Run> = Vec::new();
        let mut backgrounds = Vec::new();
        let mut line_pieces = Vec::new();
        let mut hit_lines = Vec::with_capacity(lines.len());
        let mut text_lines = Vec::with_capacity(lines.len());
        let mut attachments = vec![
            None;
            atoms
                .iter()
                .filter(|a| matches!(a.kind, AtomKind::Attachment(..)))
                .count()
        ];
        let mut slots = atoms
            .iter()
            .filter(|a| matches!(a.kind, AtomKind::Attachment(..)))
            .enumerate();
        let mut y = 0.0f32;
        let count = lines.len();
        for (n, line) in lines.iter().enumerate() {
            let last = n + 1 == count;
            let clamped = last && truncated && prepared.ellipsize != EllipsizeMode::Clip;
            // The last line a clamp shows holds the rest of its paragraph
            // and is cut at the box, as CoreText, Pango and StaticLayout
            // cut it: ending it where it broke would leave the ellipsis
            // after a word that fit and the box empty past it.
            let line = &if clamped {
                LineBox {
                    end: paragraph_end(atoms, line.end),
                    ..*line
                }
            } else {
                *line
            };
            // Atoms of the line, without trailing spaces.
            let mut end = line.end;
            while end > line.start && atoms[end - 1].kind == AtomKind::Space {
                end -= 1;
            }
            // `textIndent`: the first line of a paragraph starts `line.indent`
            // in from its leading edge, and has that much less room.
            let (start_inset, end_inset) = if prepared.rtl {
                (0.0, line.indent)
            } else {
                (line.indent, 0.0)
            };
            let available = (size.width.0 - start_inset - end_inset).max(0.0);
            let shown = &atoms[line.start..end];
            let mut pieces = if clamped {
                self.clamped_parts(shown, prepared, available)
            } else {
                shown.iter().map(Part::from).collect()
            };
            // A soft wrap across a split wide word (or a clipped line cut)
            // breaks the cursive connection across the line boundary.
            if let Some(first) = pieces.first_mut()
                && first.join & JOIN_START != 0
            {
                first.join &= !JOIN_START;
                first.width =
                    self.run_width(&styles[first.style as usize], &first.text, first.join);
            }
            if let Some(last_piece) = pieces.last_mut()
                && last_piece.join & JOIN_END != 0
            {
                last_piece.join &= !JOIN_END;
                last_piece.width = self.run_width(
                    &styles[last_piece.style as usize],
                    &last_piece.text,
                    last_piece.join,
                );
            }
            // A cut can skip attachments before a retained suffix. Match
            // their original slots rather than renumbering visible ones.
            for part in &mut pieces {
                if matches!(part.kind, AtomKind::Attachment(..)) {
                    part.attachment = slots.find(|(_, a)| a.start == part.start).map(|(i, _)| i);
                }
            }
            // Only unclamped lines keep their hanging spaces for the caret.
            let hanging: f32 = if clamped {
                0.0
            } else {
                atoms[end..line.end].iter().map(|a| a.width).sum()
            };
            let slices = match &bidi {
                Some(bidi) if bidi.needed() => {
                    let (start, runs) = bidi.line(n).unwrap_or((0, &[]));
                    if clamped {
                        bidi::clamped_visual_slices(&pieces, start, runs, prepared.rtl)
                    } else {
                        bidi::visual_slices(&pieces, start, runs)
                    }
                }
                _ => bidi::whole_pieces(&pieces, unicode_bidi::Level::ltr()),
            };
            let mut visual = Vec::with_capacity(slices.len());
            for slice in slices {
                let source = &pieces[slice.piece];
                let attachment = matches!(source.kind, AtomKind::Attachment(..));
                let text = if attachment {
                    Rc::clone(&source.text)
                } else {
                    Rc::from(&source.text[slice.bytes.clone()])
                };
                let join = if attachment {
                    0
                } else {
                    joining::slice_join(&source.text, source.join, slice.bytes.clone())
                };
                let width = if attachment
                    || (slice.bytes.start == 0 && slice.bytes.end == source.text.len())
                {
                    source.width
                } else {
                    self.run_width(&styles[source.style as usize], &text, join)
                };
                let start =
                    source.start + source.text[..slice.bytes.start].encode_utf16().count() as u32;
                visual.push(PositionedPart {
                    part: Part {
                        text,
                        style: source.style,
                        width,
                        kind: source.kind,
                        padding_glue: source.padding_glue,
                        start,
                        attachment: source.attachment,
                        ellipsis: source.ellipsis,
                        join,
                    },
                    x: 0.0,
                    level: slice.level,
                    order: (slice.piece, slice.bytes.start),
                });
            }
            let ends_paragraph = matches!(
                atoms.get(line.end).map(|a| a.kind),
                None | Some(AtomKind::Newline)
            );
            let mut width: f32 = visual.iter().map(|p| p.part.width).sum();
            let mut free = (available - width).max(0.0);
            // A justified line that wrapped spreads the width it leaves over
            // its spaces. The rest start as unjustified text does.
            let spread = if prepared.align == TextAlign::Justify && !ends_paragraph && !clamped {
                spread_per_space(&visual, free)
            } else {
                0.0
            };
            if spread > 0.0 {
                for p in &mut visual {
                    p.part.width += spread * p.part.spaces() as f32;
                }
                width += free;
                free = 0.0;
            }
            let align = match prepared.align {
                TextAlign::Auto | TextAlign::Justify if prepared.rtl => TextAlign::Right,
                TextAlign::Auto | TextAlign::Justify => TextAlign::Left,
                a => a,
            };
            let mut x = match align {
                TextAlign::Center => start_inset + free / 2.0,
                TextAlign::Right => start_inset + free,
                _ => start_inset,
            };
            let x0 = x;
            let baseline = y + line.above;
            line_pieces.clear();
            for positioned in &mut visual {
                positioned.x = x;
                let part = &positioned.part;
                let s = &styles[part.style as usize];
                let attachment = matches!(part.kind, AtomKind::Attachment(..));
                line_pieces.push(nsh_core::LinePiece {
                    x: Points(x),
                    width: Points(part.width),
                    background: s.style.background,
                    // A shifted run's box goes with its glyphs.
                    ascent: Points(if attachment {
                        0.0
                    } else {
                        s.ascent + s.style.baseline_shift.0
                    }),
                    descent: Points(if attachment {
                        0.0
                    } else {
                        s.descent - s.style.baseline_shift.0
                    }),
                });
                if let AtomKind::Attachment(_, top, ..) = part.kind
                    && let Some(slot) = part.attachment.and_then(|i| attachments.get_mut(i))
                {
                    *slot = Some((x, baseline - top));
                }
                x += part.width;
            }
            // Runs and hit parts stay in logical order for the DOM, copying
            // and caret offsets; their x positions are the visual ones above.
            let mut logical: Vec<_> = visual.iter().collect();
            logical.sort_by_key(|p| p.order);
            // Neighbouring pieces of one style and bidi level draw as one run.
            let mut merge = false;
            let mut merge_level = None;
            let mut hit_parts: Vec<HitPart> = Vec::with_capacity(visual.len());
            for positioned in logical {
                let part = &positioned.part;
                let x = positioned.x;
                let (text, style, w, start, ellipsis) = (
                    &part.text,
                    part.style,
                    part.width,
                    part.start,
                    part.ellipsis,
                );
                if part.padding_glue {
                    // Its sides cannot merge into one run: their offsets
                    // are not contiguous in the run's text without it.
                    merge = false;
                    merge_level = None;
                    continue;
                }
                if let AtomKind::Attachment(..) = part.kind {
                    hit_parts.push(HitPart {
                        x,
                        width: w,
                        style,
                        start,
                        text: None,
                    });
                    merge = false;
                    merge_level = None;
                    continue;
                }
                let s = &styles[style as usize];
                let len = text.len();
                let word_spacing = if spread > 0.0 && part.spaces() > 0 {
                    spread
                } else {
                    0.0
                };
                let index = runs.len();
                let (run, byte) = match runs.last_mut() {
                    Some(r)
                        if merge && r.style == style && merge_level == Some(positioned.level) =>
                    {
                        let byte = r.text.len();
                        r.x = r.x.min(x);
                        r.text.push_str(text);
                        r.ellipsis |= ellipsis;
                        r.word_spacing = r.word_spacing.max(word_spacing);
                        r.join =
                            (r.join & JOIN_START) | if ellipsis { 0 } else { part.join & JOIN_END };
                        (index.saturating_sub(1), byte)
                    }
                    _ => {
                        let natural = s.ascent + s.descent;
                        runs.push(Run {
                            line_height: ((line.height - natural).abs() > 0.01)
                                .then_some(line.height),
                            x,
                            rtl: positioned.level.is_rtl(),
                            y: baseline - s.ascent - s.style.baseline_shift.0,
                            text: text.to_string(),
                            style,
                            start: (!ellipsis).then_some(start),
                            links: Vec::new(),
                            ellipsis,
                            after: String::new(),
                            word_spacing,
                            join: if ellipsis { 0 } else { part.join },
                        });
                        (index, 0)
                    }
                };
                if !ellipsis {
                    if let Some(last) = hit_parts.last_mut()
                        && let Some(previous) = &mut last.text
                        && previous.run == run
                        && previous.byte + previous.len == byte
                    {
                        previous.len += len;
                        last.x = last.x.min(x);
                        last.width += w;
                    } else {
                        hit_parts.push(HitPart {
                            x,
                            width: w,
                            style,
                            start,
                            text: Some(RunText { run, byte, len }),
                        });
                    }
                }
                // A suffix has its own original UTF-16 start, not the
                // offset following the synthetic marker in the DOM.
                merge = !ellipsis;
                merge_level = Some(positioned.level);
            }
            let range = (Points(x0), Points(x0 + width));
            nsh_core::BackgroundBox::join(line_pieces.drain(..), range, |b| {
                backgrounds.push(Background {
                    x: b.x.0,
                    y: baseline - b.ascent.0,
                    width: b.width.0,
                    height: (b.ascent + b.descent).0,
                    radius: b.radius().0,
                    color: b.background.color,
                });
            });
            if !last && let Some(run) = runs.last_mut() {
                // An empty line adds its newline to the one before.
                match atoms.get(line.end) {
                    Some(a) if a.kind == AtomKind::Newline => run.after.push('\n'),
                    _ => atoms[end..line.end]
                        .iter()
                        .for_each(|a| run.after.push_str(&a.text)),
                }
            }
            let first = &styles[atoms.get(line.start).map_or(0, |a| a.style) as usize];
            // An empty line (a break right after another, or after the last
            // one) starts where the break before it ended.
            let start = atoms.get(line.start).map_or_else(
                || {
                    line.start
                        .checked_sub(1)
                        .and_then(|i| atoms.get(i))
                        .map_or(0, |a| a.end)
                },
                |a| a.start,
            );
            // Before the break character, never after it.
            let line_end = match line.end.checked_sub(1).and_then(|i| atoms.get(i)) {
                Some(a) if line.end > line.start => a.end,
                _ => start,
            };
            text_lines.push(TextLine {
                text: String::new(),
                start,
                end: line_end,
                x: Points(x0),
                y: Points(y),
                width: Points(width + hanging),
                height: Points(line.height),
                // From the line's top, as the other backends report it:
                // `y + ascender` is the baseline the runs are drawn on, with
                // the half-leading above the glyphs.
                ascender: Points(line.above),
                descender: Points((line.height - line.above).max(0.0)),
                cap_height: first.style.font_size * 0.7,
                x_height: first.style.font_size * 0.5,
            });
            let keep_spaces = ends_paragraph
                && !clamped
                && !prepared.rtl
                && matches!(align, TextAlign::Left)
                && end < line.end;
            let trailing = keep_spaces.then(|| TrailingSpaces {
                x,
                start: atoms[end].start,
                widths: atoms[end..line.end]
                    .iter()
                    .flat_map(|a| {
                        let count = a.text.len();
                        std::iter::repeat_n(a.width / count as f32, count)
                    })
                    .collect(),
            });
            hit_lines.push(HitLine {
                parts: hit_parts,
                trailing,
                stops: OnceLock::new(),
            });
            y += line.height;
        }
        if !prepared.links.is_empty() {
            for run in &mut runs {
                if let Some(start) = run.start {
                    let text = match run.ellipsis {
                        true => run.text.strip_suffix('…').unwrap_or(&run.text),
                        false => &run.text,
                    };
                    run.links = link_parts(&prepared.links, start, text);
                }
            }
        }
        TextLayout(Arc::new(WebLayout {
            runs,
            backgrounds,
            styles,
            lines: text_lines,
            hit: hit_lines,
            attachments,
            cut: truncated,
        }))
    }

    fn lines(&self, layout: &TextLayout) -> Vec<TextLine> {
        layout
            .downcast::<WebLayout>()
            .map_or_else(Vec::new, |l| l.lines.clone())
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<nsh_core::Point<Points>>> {
        layout.downcast::<WebLayout>().map_or_else(Vec::new, |l| {
            l.attachments
                .iter()
                .map(|a| a.map(|(x, y)| nsh_core::geometry::point(Points(x), Points(y))))
                .collect()
        })
    }

    fn hit_test(&self, layout: &TextLayout, point: Point<Points>) -> TextPosition {
        let Some(l) = layout.downcast::<WebLayout>() else {
            return TextPosition::default();
        };
        hit::hit_test(&l.lines, |i| self.stops(l, i), point)
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        let l = layout.downcast::<WebLayout>()?;
        hit::caret_rect(&l.lines, |i| self.stops(l, i), position)
    }

    fn range_rects(&self, layout: &TextLayout, range: Range<u32>, out: &mut Vec<Bounds<Points>>) {
        let Some(l) = layout.downcast::<WebLayout>() else {
            return;
        };
        hit::range_rects(&l.lines, |i| self.stops(l, i), range, out);
    }

    fn register_font(&self, data: &[u8]) -> Result<(), String> {
        let font = parse_font(data)?;
        let family = font_name(&font, skrifa::raw::types::NameId::TYPOGRAPHIC_FAMILY_NAME)
            .or_else(|| font_name(&font, skrifa::raw::types::NameId::FAMILY_NAME))
            .ok_or("the font has no family name")?;
        let (min, max) = weight_range(&font);
        ffi::register_font(&family, data, min, max, font_is_italic(&font));
        // Widths measured with a fallback font are stale now (and again
        // when the face finishes loading: `nsh_fonts_loaded`).
        self.clear_caches();
        Ok(())
    }
}

/// Canvas drawings use the same font and numeric-variant measurements as text.
#[cfg(feature = "browser-core")]
pub(crate) fn canvas_width(font: &nsh_core::canvas::CanvasFont, text: &str) -> f32 {
    let css = crate::canvas::font(font);
    match css::font_variant_numeric(font.variant) {
        Some(numeric) => ffi::measure_numeric_text(&css, &numeric, "normal", text),
        None => ffi::measure_text(&css, text),
    }
}

/// Canvas `measureText`'s font box: the ascent and descent of `font`'s line,
/// as text lays it out.
#[cfg(feature = "browser-core")]
pub(crate) fn canvas_extent(font: &nsh_core::canvas::CanvasFont) -> (f32, f32) {
    line_extents(&crate::canvas::font(font), font.size.0)
}

/// The ascent and descent of a line in the CSS `font` of `size`: the
/// browser's, or a share of the size while it has none (the face not loaded).
fn line_extents(font: &str, size: f32) -> (f32, f32) {
    let (ascent, descent) = ffi::font_metrics(font);
    if ascent > 0.0 {
        (ascent, descent)
    } else {
        (size * 0.93, size * 0.24)
    }
}

/// `data`'s first font, if it has the tables every font does.
fn parse_font(data: &[u8]) -> Result<skrifa::FontRef<'_>, String> {
    use skrifa::raw::TableProvider as _;
    let font = skrifa::FontRef::from_index(data, 0).map_err(|e| e.to_string())?;
    font.head().map_err(|e| e.to_string())?;
    Ok(font)
}

/// A font's first name `id` in a Unicode encoding (the Unicode platform, or
/// Windows' symbol or BMP encoding), the ones a family name is read from.
fn font_name(font: &skrifa::FontRef<'_>, id: skrifa::raw::types::NameId) -> Option<String> {
    use skrifa::raw::TableProvider as _;
    let name = font.name().ok()?;
    name.name_record()
        .iter()
        .filter(|r| {
            r.name_id() == id && matches!((r.platform_id(), r.encoding_id()), (0, _) | (3, 0 | 1))
        })
        .find_map(|r| r.string(name.string_data()).ok())
        .map(|s| s.chars().collect())
}

/// A font's OS/2 weight class (400 without the table).
fn font_weight(font: &skrifa::FontRef<'_>) -> u16 {
    use skrifa::raw::TableProvider as _;
    font.os2().map_or(400, |os2| os2.us_weight_class())
}

/// Whether a font is italic: OS/2 says so, or its `post` italic angle is
/// not 0.
fn font_is_italic(font: &skrifa::FontRef<'_>) -> bool {
    use skrifa::raw::{TableProvider as _, tables::os2::SelectionFlags};
    font.os2()
        .is_ok_and(|os2| os2.fs_selection().contains(SelectionFlags::ITALIC))
        || font
            .post()
            .is_ok_and(|post| post.italic_angle() != skrifa::raw::types::Fixed::ZERO)
}
