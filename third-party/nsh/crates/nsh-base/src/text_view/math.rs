//! TeX formulas typeset by RaTeX (KaTeX's parser and layout, in Rust): what
//! a `TextView` shows for a formula without the app's `renderMath`.
//!
//! [`typeset`] parses and lays out the TeX into RaTeX's display list
//! (glyphs of KaTeX's fonts, rules and paths, placed in ems from the
//! formula's top left), caching laid-out lists and rejected TeX fragments
//! by `(tex, display)`; [`render`] draws it on a canvas, each glyph as its
//! outline from the KaTeX fonts (`fonts/katex.pack.zst`, OFL; embedded in the
//! native runtimes, the page's on the web: `formula.rs`), so a formula looks
//! the same on every platform and needs no font installed.
//! Glyphs and rules take the text's color (`currentColor`), but where the
//! TeX sets one (`\color`). TeX RaTeX cannot read fails, and the view shows
//! the TeX itself.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

use nsh_core::{SvgPaint, element::Painter, prelude::*};
use ratex_font::FontId;
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_types::{Color as TexColor, DisplayItem, DisplayList, MathStyle, PathCommand};
use skrifa::{
    FontRef, GlyphId, MetadataProvider as _, OutlineGlyphCollection,
    charmap::Charmap,
    instance::{LocationRef, Size},
    outline::{DrawSettings, OutlinePen},
    raw::TableProvider as _,
};

/// A formula laid out, in ems.
#[derive(Debug, Clone)]
struct Formula {
    list: DisplayList,
}

/// Maximum number of `(tex, display)` entries retained by [`CACHE`],
/// including negative (`None`) results for rejected TeX fragments.
const CACHE_SIZE: usize = 512;

/// Maximum number of `(tex, display) -> bool` validity entries retained by
/// [`CACHE`] so large documents with more than [`CACHE_SIZE`] formulas do not
/// repeat typesetting during selection matching.
const VALID_CACHE_SIZE: usize = 16384;

/// Maximum TeX source length eligible for caching so oversized or malformed
/// inputs cannot pin large strings in cache slots.
const MAX_CACHED_TEX_LEN: usize = 4096;

static CACHE: Mutex<FormulaCache> = Mutex::new(FormulaCache::new());

struct CachedFormula {
    used: u64,
    formula: Option<Arc<Formula>>,
}

struct FormulaCache {
    /// Separate maps for inline (`0`) and display (`1`) formulas.
    entries: [Option<HashMap<Box<str>, CachedFormula>>; 2],
    /// Bounded validity cache for inline (`0`) and display (`1`) formulas.
    valid: [Option<HashMap<Box<str>, bool>>; 2],
    tick: u64,
}

impl FormulaCache {
    const fn new() -> Self {
        Self {
            entries: [None, None],
            valid: [None, None],
            tick: 0,
        }
    }

    fn valid_len(&self) -> usize {
        self.valid
            .iter()
            .filter_map(Option::as_ref)
            .map(HashMap::len)
            .sum()
    }

    fn get_valid(&self, tex: &str, display: bool) -> Option<bool> {
        let bucket = usize::from(display);
        if let Some(&ok) = self.valid[bucket].as_ref()?.get(tex) {
            return Some(ok);
        }
        self.entries[bucket]
            .as_ref()?
            .get(tex)
            .map(|entry| entry.formula.is_some())
    }

    fn record_valid(&mut self, tex: &str, display: bool, ok: bool) {
        if tex.len() > MAX_CACHED_TEX_LEN {
            return;
        }
        let bucket = usize::from(display);
        if self.valid[bucket]
            .as_ref()
            .is_some_and(|m| m.contains_key(tex))
        {
            return;
        }
        if self.valid_len() >= VALID_CACHE_SIZE
            && let Some(map) = self.valid[bucket].as_mut()
        {
            map.clear();
        }
        self.valid[bucket]
            .get_or_insert_with(HashMap::new)
            .insert(Box::from(tex), ok);
    }

    fn len(&self) -> usize {
        self.entries
            .iter()
            .filter_map(Option::as_ref)
            .map(HashMap::len)
            .sum()
    }

    fn get(&mut self, tex: &str, display: bool) -> Option<Option<Arc<Formula>>> {
        let entry = self.entries[usize::from(display)].as_mut()?.get_mut(tex)?;
        self.tick = self.tick.wrapping_add(1);
        entry.used = self.tick;
        Some(entry.formula.clone())
    }

    fn insert(&mut self, tex: &str, display: bool, formula: Option<Arc<Formula>>) {
        self.tick = self.tick.wrapping_add(1);
        let used = self.tick;
        let bucket = usize::from(display);
        if let Some(entry) = self.entries[bucket].as_mut().and_then(|m| m.get_mut(tex)) {
            entry.used = used;
            entry.formula = formula;
            return;
        }
        if self.len() >= CACHE_SIZE {
            self.evict_lru();
        }
        self.entries[bucket]
            .get_or_insert_with(HashMap::new)
            .insert(Box::from(tex), CachedFormula { used, formula });
    }

    fn evict_lru(&mut self) {
        let victim = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(bucket, map)| {
                map.as_ref()?
                    .iter()
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(key, entry)| (bucket, key, entry.used))
            })
            .min_by_key(|(_, _, used)| *used)
            .map(|(bucket, key, _)| (bucket, key.clone()));
        if let Some((bucket, key)) = victim
            && let Some(map) = self.entries[bucket].as_mut()
        {
            map.remove(&key);
        }
    }
}

fn lock_cache() -> MutexGuard<'static, FormulaCache> {
    CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Parses and lays out `tex` without touching [`CACHE`].
fn typeset_uncached(tex: &str, display: bool) -> Option<Formula> {
    let nodes = ratex_parser::parse(tex).ok()?;
    let options = LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: TexColor::BLACK,
        ..LayoutOptions::default()
    };
    let root = layout(&nodes, &options);
    validate_layout(&root).ok()?;
    let list = to_display_list(&root);
    (list.width.is_finite() && list.height.is_finite() && list.depth.is_finite())
        .then_some(Formula { list })
}

/// Parses and lays out `tex`, reusing cached results by `(tex, display)`;
/// `display` for a block of its own (limits over operators, full-size
/// fractions). `None` for TeX RaTeX cannot read.
fn typeset(tex: &str, display: bool) -> Option<Arc<Formula>> {
    if tex.len() > MAX_CACHED_TEX_LEN {
        return typeset_uncached(tex, display).map(Arc::new);
    }
    if let Some(cached) = lock_cache().get(tex, display) {
        return cached;
    }
    // Release the cache lock while RaTeX parses and lays out the TeX.
    let formula = typeset_uncached(tex, display).map(Arc::new);
    let mut cache = lock_cache();
    cache.record_valid(tex, display, formula.is_some());
    cache.insert(tex, display, formula.clone());
    formula
}

/// The color an item is drawn in: the text's for the default (black),
/// else the TeX's own.
fn paint(p: Painter, color: &TexColor) -> Painter {
    if *color == TexColor::BLACK {
        p.fill_style_from_view(SvgPaint::CurrentColor)
    } else {
        p.fill_style(Hsla::from(Rgba {
            r: color.r,
            g: color.g,
            b: color.b,
            a: color.a,
        }))
    }
}

/// The KaTeX fonts, in the order of `fonts/katex.pack.zst`.
const FONTS: [(FontId, &str); 19] = [
    (FontId::AmsRegular, "AMS-Regular"),
    (FontId::CaligraphicRegular, "Caligraphic-Regular"),
    (FontId::FrakturRegular, "Fraktur-Regular"),
    (FontId::FrakturBold, "Fraktur-Bold"),
    (FontId::MainBold, "Main-Bold"),
    (FontId::MainBoldItalic, "Main-BoldItalic"),
    (FontId::MainItalic, "Main-Italic"),
    (FontId::MainRegular, "Main-Regular"),
    (FontId::MathBoldItalic, "Math-BoldItalic"),
    (FontId::MathItalic, "Math-Italic"),
    (FontId::SansSerifBold, "SansSerif-Bold"),
    (FontId::SansSerifItalic, "SansSerif-Italic"),
    (FontId::SansSerifRegular, "SansSerif-Regular"),
    (FontId::ScriptRegular, "Script-Regular"),
    (FontId::Size1Regular, "Size1-Regular"),
    (FontId::Size2Regular, "Size2-Regular"),
    (FontId::Size3Regular, "Size3-Regular"),
    (FontId::Size4Regular, "Size4-Regular"),
    (FontId::TypewriterRegular, "Typewriter-Regular"),
];

/// The KaTeX fonts in one file ([`crate::MATH_FONTS`]): each font's length
/// (`u32`, little endian), then its bytes, in the order of [`FONTS`].
fn pack() -> &'static [u8] {
    #[cfg(target_arch = "wasm32")]
    return super::formula::fonts();
    #[cfg(not(target_arch = "wasm32"))]
    crate::MATH_FONTS
}

/// The KaTeX font a display list names, unpacked on the first formula.
fn face(font: &str) -> Option<&'static Face> {
    static FACES: OnceLock<HashMap<FontId, Face>> = OnceLock::new();
    let faces = FACES.get_or_init(|| {
        let Ok(pack) = zstd::decode_all(pack()) else {
            log::error!("the KaTeX fonts do not unpack");
            return HashMap::new();
        };
        // Faces borrow their bytes for good: one buffer, kept for the process.
        let mut rest: &'static [u8] = Vec::leak(pack);
        let mut faces = HashMap::new();
        for (id, _) in FONTS {
            let Some((len, tail)) = rest.split_first_chunk::<4>() else {
                break;
            };
            let len = u32::from_le_bytes(*len) as usize;
            let Some((bytes, tail)) = (len <= tail.len()).then(|| tail.split_at(len)) else {
                break;
            };
            rest = tail;
            if let Some(face) = Face::parse(bytes) {
                faces.insert(id, face);
            }
        }
        faces
    });
    faces.get(&FontId::parse(font)?)
}

/// A KaTeX font, read for its glyphs' outlines.
struct Face {
    charmap: Charmap<'static>,
    outlines: OutlineGlyphCollection<'static>,
    #[cfg(test)]
    metrics: skrifa::metrics::GlyphMetrics<'static>,
    units_per_em: u16,
}

impl Face {
    fn parse(bytes: &'static [u8]) -> Option<Self> {
        let font = FontRef::new(bytes).ok()?;
        Some(Self {
            charmap: font.charmap(),
            outlines: font.outline_glyphs(),
            #[cfg(test)]
            metrics: font.glyph_metrics(Size::unscaled(), LocationRef::default()),
            units_per_em: font.head().ok()?.units_per_em(),
        })
    }

    fn glyph_index(&self, ch: char) -> Option<GlyphId> {
        self.charmap.map(ch)
    }

    fn units_per_em(&self) -> u16 {
        self.units_per_em
    }

    /// Draws `glyph`'s outline, in font units, into `pen`.
    fn outline_glyph(&self, glyph: GlyphId, pen: &mut impl OutlinePen) {
        if let Some(outline) = self.outlines.get(glyph) {
            let settings = DrawSettings::unhinted(Size::unscaled(), LocationRef::default());
            if let Err(e) = outline.draw(settings, pen) {
                log::debug!("a KaTeX glyph does not draw: {e}");
            }
        }
    }

    #[cfg(test)]
    fn glyph_bounding_box(&self, glyph: GlyphId) -> Option<skrifa::metrics::BoundingBox> {
        self.metrics.bounds(glyph)
    }
}

/// Records a glyph's outline as canvas path commands, from font units
/// (y up) to points (y down) with `scale` points per unit.
struct Outline {
    p: Option<Painter>,
    x: f32,
    y: f32,
    scale: f32,
}

impl Outline {
    fn at(&self, x: f32, y: f32) -> Point<Points> {
        point(px(self.x + x * self.scale), px(self.y - y * self.scale))
    }

    fn with(&mut self, f: impl FnOnce(Painter) -> Painter) {
        let p = self.p.take().expect("painter");
        self.p = Some(f(p));
    }
}

impl OutlinePen for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        let to = self.at(x, y);
        self.with(|p| p.move_to(to.x.0, to.y.0));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let to = self.at(x, y);
        self.with(|p| p.line_to(to.x.0, to.y.0));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (c, to) = (self.at(x1, y1), self.at(x, y));
        self.with(|p| p.quadratic_curve_to(c, to));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (c1, c2, to) = (self.at(x1, y1), self.at(x2, y2), self.at(x, y));
        self.with(|p| p.bezier_curve_to(c1, c2, to));
    }

    fn close(&mut self) {
        self.with(Painter::close_path);
    }
}

/// Draws `list` at `size` points per em inside `view_box`, its top `top`
/// points below the view box's.
fn draw(list: &DisplayList, size: f32, top: f32, view_box: Bounds<Points>) -> Painter {
    let mut p = Painter::new().fit_view_box(view_box);
    let pt = |v: f64| v as f32 * size;
    for item in &list.items {
        p = match item {
            DisplayItem::GlyphPath {
                x,
                y,
                scale,
                font,
                char_code,
                color,
            } => {
                let Some(face) = face(font) else {
                    continue;
                };
                let id = FontId::parse(font).unwrap_or(FontId::MainRegular);
                let ch = ratex_font::katex_ttf_glyph_char(id, *char_code);
                let Some(glyph) = face.glyph_index(ch) else {
                    continue;
                };
                let units = f32::from(face.units_per_em());
                let mut outline = Outline {
                    p: Some(paint(p, color).begin_path()),
                    x: pt(*x),
                    y: top + pt(*y),
                    scale: size * *scale as f32 / units,
                };
                face.outline_glyph(glyph, &mut outline);
                outline.p.take().expect("painter").fill()
            }
            DisplayItem::Line {
                x,
                y,
                width,
                thickness,
                color,
                ..
            } => {
                // At least a hairline, centered on the rule's line.
                let t = pt(*thickness).max(1.0);
                paint(p, color).fill_rect(pt(*x), top + pt(*y) - t / 2.0, pt(*width), t)
            }
            DisplayItem::Rect {
                x,
                y,
                width,
                height,
                color,
            } => paint(p, color).fill_rect(pt(*x), top + pt(*y), pt(*width), pt(*height)),
            DisplayItem::Path {
                x,
                y,
                commands,
                fill,
                color,
            } => {
                let (ox, oy) = (pt(*x), top + pt(*y));
                let at = |x: f64, y: f64| point(px(ox + pt(x)), px(oy + pt(y)));
                let mut q = paint(p, color).begin_path();
                for c in commands {
                    q = match *c {
                        PathCommand::MoveTo { x, y } => {
                            let to = at(x, y);
                            q.move_to(to.x.0, to.y.0)
                        }
                        PathCommand::LineTo { x, y } => {
                            let to = at(x, y);
                            q.line_to(to.x.0, to.y.0)
                        }
                        PathCommand::QuadTo { x1, y1, x, y } => {
                            q.quadratic_curve_to(at(x1, y1), at(x, y))
                        }
                        PathCommand::CubicTo {
                            x1,
                            y1,
                            x2,
                            y2,
                            x,
                            y,
                        } => q.bezier_curve_to(at(x1, y1), at(x2, y2), at(x, y)),
                        PathCommand::Close => q.close_path(),
                    };
                }
                if *fill {
                    q.fill()
                } else {
                    q.stroke_style_from_view(SvgPaint::CurrentColor)
                        .line_width((size * 0.04).max(1.0))
                        .stroke()
                }
            }
        };
    }
    p
}

/// Reference points per em a formula's view box is drawn in.
const REFERENCE_SIZE: f32 = 15.0;

/// How far the math axis is above the baseline, in ems (TeX's
/// `axis_height`, KaTeX's 0.25): where an inline formula's middle goes.
const AXIS: f64 = 0.25;

/// Room above and below a formula's box, in ems. The box comes from KaTeX's
/// metrics, which leave out how far round glyphs like `0` and `6` overshoot
/// the baseline and cap height, and the canvas clips what leaves it.
const OVERSHOOT: f64 = 0.05;

/// `formula` drawn in a view box at [`REFERENCE_SIZE`] points per em, scaled
/// by the surrounding text's resolved font size. Inline (not `display`), the
/// box is padded so its middle is the formula's math axis, which
/// `align-middle` puts at the middle of the text's x height.
fn render(formula: &Formula, display: bool) -> AnyElement {
    let list = &formula.list;
    let (above, below) = if display {
        (list.height + OVERSHOOT, list.depth + OVERSHOOT)
    } else {
        let half = (list.height - AXIS).max(list.depth + AXIS) + OVERSHOOT;
        (half + AXIS, half - AXIS)
    };
    let top = ((above - list.height) as f32) * REFERENCE_SIZE;
    let width = (list.width.max(0.0) as f32) * REFERENCE_SIZE;
    let height = ((above + below).max(0.0) as f32) * REFERENCE_SIZE;
    let view_box = Bounds::new(Point::default(), size(px(width), px(height)));
    let painter = draw(list, REFERENCE_SIZE, top, view_box);
    canvas(painter)
        .scale_by_font_size(px(REFERENCE_SIZE))
        .self_center()
        .flex_none()
        .into_element()
}

/// `tex` typeset and drawn at the surrounding text's font size.
pub(super) fn formula(tex: &str, display: bool) -> Option<AnyElement> {
    Some(render(typeset(tex, display)?.as_ref(), display))
}

struct SvgOutline {
    d: String,
    x: f32,
    y: f32,
    scale: f32,
}

impl SvgOutline {
    fn push_xy(&mut self, x: f32, y: f32) {
        use std::fmt::Write as _;
        let _ = write!(
            self.d,
            "{:.2} {:.2}",
            self.x + x * self.scale,
            self.y - y * self.scale
        );
    }
}

impl OutlinePen for SvgOutline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.d.push('M');
        self.push_xy(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.d.push('L');
        self.push_xy(x, y);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.d.push('Q');
        self.push_xy(x1, y1);
        self.d.push(' ');
        self.push_xy(x, y);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.d.push('C');
        self.push_xy(x1, y1);
        self.d.push(' ');
        self.push_xy(x2, y2);
        self.d.push(' ');
        self.push_xy(x, y);
    }

    fn close(&mut self) {
        self.d.push('Z');
    }
}

fn svg_paint(color: &TexColor) -> String {
    if *color == TexColor::BLACK {
        return "currentColor".to_owned();
    }
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    if color.a >= 0.999 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r},{g},{b},{:.3})", color.a.clamp(0.0, 1.0))
    }
}

/// `tex` typeset into a self-contained SVG with vector glyph outlines at `size` points per em.
pub(super) fn render_svg(tex: &str, display: bool, size: f32) -> Option<String> {
    use std::fmt::Write as _;
    let size = if size.is_finite() && size > 0.0 {
        size.clamp(6.0, 128.0)
    } else {
        18.0
    };
    let formula = typeset(tex, display)?;
    let list = &formula.list;
    let (above, below) = if display {
        (list.height + OVERSHOOT, list.depth + OVERSHOOT)
    } else {
        let half = (list.height - AXIS).max(list.depth + AXIS) + OVERSHOOT;
        (half + AXIS, half - AXIS)
    };
    let top = ((above - list.height) as f32) * size;
    let width = (list.width as f32 * size).max(1.0);
    let height = ((above + below) as f32 * size).max(1.0);
    let pt = |v: f64| v as f32 * size;

    let mut body = String::with_capacity(list.items.len() * 64);
    for item in &list.items {
        match item {
            DisplayItem::GlyphPath {
                x,
                y,
                scale,
                font,
                char_code,
                color,
            } => {
                let Some(f) = face(font) else {
                    continue;
                };
                let id = FontId::parse(font).unwrap_or(FontId::MainRegular);
                let ch = ratex_font::katex_ttf_glyph_char(id, *char_code);
                let Some(glyph) = f.glyph_index(ch) else {
                    continue;
                };
                let units = f32::from(f.units_per_em());
                let mut outline = SvgOutline {
                    d: String::new(),
                    x: pt(*x),
                    y: top + pt(*y),
                    scale: size * *scale as f32 / units,
                };
                f.outline_glyph(glyph, &mut outline);
                if !outline.d.is_empty() {
                    let fill = svg_paint(color);
                    let _ = write!(body, "<path d=\"{}\" fill=\"{fill}\"/>", outline.d);
                }
            }
            DisplayItem::Line {
                x,
                y,
                width,
                thickness,
                color,
                ..
            } => {
                let t = pt(*thickness).max(1.0);
                let fill = svg_paint(color);
                let _ = write!(
                    body,
                    "<rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"{fill}\"/>",
                    pt(*x),
                    top + pt(*y) - t / 2.0,
                    pt(*width).max(0.0),
                    t
                );
            }
            DisplayItem::Rect {
                x,
                y,
                width,
                height,
                color,
            } => {
                let fill = svg_paint(color);
                let _ = write!(
                    body,
                    "<rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"{fill}\"/>",
                    pt(*x),
                    top + pt(*y),
                    pt(*width).max(0.0),
                    pt(*height).max(0.0)
                );
            }
            DisplayItem::Path {
                x,
                y,
                commands,
                fill,
                color,
            } => {
                let (ox, oy) = (pt(*x), top + pt(*y));
                let mut d = String::new();
                for c in commands {
                    match *c {
                        PathCommand::MoveTo { x, y } => {
                            let _ = write!(d, "M{:.2} {:.2}", ox + pt(x), oy + pt(y));
                        }
                        PathCommand::LineTo { x, y } => {
                            let _ = write!(d, "L{:.2} {:.2}", ox + pt(x), oy + pt(y));
                        }
                        PathCommand::QuadTo { x1, y1, x, y } => {
                            let _ = write!(
                                d,
                                "Q{:.2} {:.2} {:.2} {:.2}",
                                ox + pt(x1),
                                oy + pt(y1),
                                ox + pt(x),
                                oy + pt(y)
                            );
                        }
                        PathCommand::CubicTo {
                            x1,
                            y1,
                            x2,
                            y2,
                            x,
                            y,
                        } => {
                            let _ = write!(
                                d,
                                "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                                ox + pt(x1),
                                oy + pt(y1),
                                ox + pt(x2),
                                oy + pt(y2),
                                ox + pt(x),
                                oy + pt(y)
                            );
                        }
                        PathCommand::Close => d.push('Z'),
                    }
                }
                if !d.is_empty() {
                    let paint_color = svg_paint(color);
                    if *fill {
                        let _ = write!(body, "<path d=\"{d}\" fill=\"{paint_color}\"/>");
                    } else {
                        let sw = (size * 0.04).max(1.0);
                        let _ = write!(
                            body,
                            "<path d=\"{d}\" fill=\"none\" stroke=\"{paint_color}\" stroke-width=\"{sw:.2}\"/>"
                        );
                    }
                }
            }
        }
    }

    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width:.2}\" height=\"{height:.2}\" viewBox=\"0 0 {width:.2} {height:.2}\" role=\"img\">{body}</svg>"
    ))
}

/// Cached result of [`can_typeset`] without invoking RaTeX on a miss.
pub(super) fn cached_can_typeset(tex: &str, display: bool) -> Option<bool> {
    lock_cache().get_valid(tex, display)
}

/// Whether `tex` can be typeset (cached in [`CACHE`]'s validity and
/// display-list caches).
pub(super) fn can_typeset(tex: &str, display: bool) -> bool {
    if let Some(ok) = lock_cache().get_valid(tex, display) {
        return ok;
    }
    typeset(tex, display).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_formulas_typeset() {
        for tex in [
            "E = mc^2",
            "x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}",
            "\\int_0^\\infty e^{-x^2} \\, dx = \\frac{\\sqrt{\\pi}}{2}",
            "\\lim_{n \\to \\infty} \\left(1 + \\frac{1}{n}\\right)^n = e",
            "\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}",
            "f(x) = \\begin{cases} x^2 & x \\geq 0 \\\\ -x & \\text{otherwise} \\end{cases}",
            "\\mathbb{R}^n \\to \\mathcal{L}",
        ] {
            let formula = typeset(tex, true).unwrap_or_else(|| panic!("{tex}"));
            assert!(formula.list.width > 0.0, "{tex}");
            assert!(!formula.list.items.is_empty(), "{tex}");
        }
    }

    #[test]
    fn glyphs_stay_inside_the_padded_box() {
        for tex in [
            "\\tfrac{1000}{60}",
            "\\frac{1000}{60}",
            "x^2",
            "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}",
            "\\sum_{n=1}^{\\infty} \\frac{1}{n^2} = \\frac{\\pi^2}{6}",
            "\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}",
        ] {
            let list = &typeset(tex, true).unwrap_or_else(|| panic!("{tex}")).list;
            for item in &list.items {
                let DisplayItem::GlyphPath {
                    y,
                    scale,
                    font,
                    char_code,
                    ..
                } = item
                else {
                    continue;
                };
                let face = face(font).expect("font");
                let id = FontId::parse(font).unwrap_or(FontId::MainRegular);
                let ch = ratex_font::katex_ttf_glyph_char(id, *char_code);
                let Some(bounds) = face
                    .glyph_index(ch)
                    .and_then(|glyph| face.glyph_bounding_box(glyph))
                else {
                    continue;
                };
                let em = *scale / f64::from(face.units_per_em());
                let top = *y - f64::from(bounds.y_max) * em;
                let bottom = *y - f64::from(bounds.y_min) * em;
                assert!(top >= -OVERSHOOT, "{tex}: {ch:?} top {top}");
                assert!(
                    bottom <= list.height + list.depth + OVERSHOOT,
                    "{tex}: {ch:?} bottom {bottom}"
                );
            }
        }
    }

    #[test]
    fn every_glyph_has_a_font() {
        let formula = typeset(
            "\\sum_{i} \\mathbb{Z} \\mathfrak{g} \\sqrt{x} \\Bigg(",
            true,
        )
        .unwrap();
        for item in &formula.list.items {
            if let DisplayItem::GlyphPath { font, .. } = item {
                assert!(face(font).is_some(), "{font}");
            }
        }
    }

    #[test]
    fn unknown_tex_fails() {
        assert!(typeset("\\frac{a}", false).is_none());
        assert!(typeset("{a", false).is_none());
        assert!(typeset(&"{".repeat(10_000), false).is_none());
    }

    #[test]
    fn every_font_unpacks() {
        for (_, name) in FONTS {
            assert!(face(name).is_some(), "{name}");
        }
    }

    #[test]
    fn typeset_reuses_cached_display_lists_and_separates_styles() {
        let tex = "\\sum_{n=1}^{\\infty} \\frac{1}{n^2}";
        let inline_first = typeset(tex, false).unwrap();
        let inline_second = typeset(tex, false).unwrap();
        assert!(Arc::ptr_eq(&inline_first, &inline_second));

        let display_first = typeset(tex, true).unwrap();
        let display_second = typeset(tex, true).unwrap();
        assert!(Arc::ptr_eq(&display_first, &display_second));
        assert!(!Arc::ptr_eq(&inline_first, &display_first));
    }

    #[test]
    fn formula_cache_negatively_caches_evicts_lru_and_skips_oversized_tex() {
        let mut cache = FormulaCache::new();
        let dummy = Arc::new(typeset_uncached("x", false).unwrap());
        cache.insert("k0", false, Some(dummy.clone()));
        cache.insert("bad0", true, None);
        for i in 1..(CACHE_SIZE - 1) {
            cache.insert(&format!("k{i}"), i % 2 == 1, Some(dummy.clone()));
        }
        assert_eq!(cache.len(), CACHE_SIZE);
        // Touch `k0` and `bad0` so `k1` becomes the least recently used entry.
        assert!(cache.get("k0", false).unwrap().is_some());
        assert!(cache.get("bad0", true).unwrap().is_none());

        cache.insert("overflow", false, Some(dummy));
        assert_eq!(cache.len(), CACHE_SIZE);
        assert!(cache.get("k0", false).is_some());
        assert!(cache.get("bad0", true).is_some());
        assert!(cache.get("k1", true).is_none());
        assert!(cache.get("overflow", false).is_some());

        let huge = "{".repeat(MAX_CACHED_TEX_LEN + 1);
        let len_before = lock_cache().len();
        assert!(typeset(&huge, false).is_none());
        assert_eq!(lock_cache().len(), len_before);
        assert!(lock_cache().get(&huge, false).is_none());
    }

    /// `cargo test --release -p nsh-base --features math --lib
    /// bench_formula_typeset_cache -- --ignored --nocapture --test-threads=1`.
    #[test]
    #[ignore = "benchmark"]
    fn bench_formula_typeset_cache() {
        let samples = [
            ("E = mc^2", false),
            ("x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}", false),
            (
                "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}",
                true,
            ),
            (
                "\\lim_{n \\to \\infty} \\left(1 + \\frac{1}{n}\\right)^n = e",
                false,
            ),
            (
                "\\sum_{n=1}^{\\infty} \\frac{1}{n^2} = \\frac{\\pi^2}{6}",
                false,
            ),
            ("\\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}", true),
            (
                "f(x) = \\begin{cases} x^2 & x \\geq 0 \\\\ -x & \\text{otherwise} \\end{cases}",
                false,
            ),
            ("\\mathbb{R}^n \\to \\mathcal{L}", false),
            ("\\frac{a", false),
            ("\\sqrt{x", false),
        ];
        const ITERS: usize = 500;
        let t0 = std::time::Instant::now();
        let mut uncached_ok = 0usize;
        for _ in 0..ITERS {
            for &(tex, display) in &samples {
                if typeset_uncached(tex, display).is_some() {
                    uncached_ok += 1;
                }
            }
        }
        let uncached = t0.elapsed();

        for &(tex, display) in &samples {
            let _ = typeset(tex, display);
        }
        let t1 = std::time::Instant::now();
        let mut cached_ok = 0usize;
        for _ in 0..ITERS {
            for &(tex, display) in &samples {
                if typeset(tex, display).is_some() {
                    cached_ok += 1;
                }
            }
        }
        let cached = t1.elapsed();
        assert_eq!(uncached_ok, cached_ok);
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
        println!(
            "typeset_cache ({ITERS}x{} formulas): uncached {:.2} ms | cached {:.2} ms | {:.1}x speedup",
            samples.len(),
            ms(uncached),
            ms(cached),
            uncached.as_secs_f64() / cached.as_secs_f64().max(1e-9),
        );
    }
}
