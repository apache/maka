use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
    sync::{Arc, LazyLock, Mutex},
};

use ordered_float::OrderedFloat;
use taffy::{
    AlignContent, AlignItems, Dimension, Display, FlexDirection, FlexWrap, LengthPercentage,
    LengthPercentageAuto, Position,
};

use crate::{
    css,
    effects::{
        BackdropMaterial, BlendMode, BoxShadow, ClipPath, Cursor, Effects, Filter, GlassEffect,
        Gradient, KeyframeAnimation, Keyframes, MacOsBackdrop, Outline, Transition,
        TransitionProps,
    },
    element::PropEnum,
    geometry::{
        AbsoluteLength, Corners, DefiniteLength, Edges, Percentage, Point, Points, REM_SIZE, Size,
        percentage, point, px,
    },
    grid,
    transform::{Transform, TransformKind},
};

/// An sRGB color packed as `0xRRGGBBAA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Color(pub u32);

impl Color {
    /// Fully transparent.
    pub const TRANSPARENT: Color = Color(0);
    /// Opaque black.
    pub const BLACK: Color = Color(0x0000_00ff);

    /// Creates a color from 8-bit components.
    #[inline]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color((r as u32) << 24 | (g as u32) << 16 | (b as u32) << 8 | a as u32)
    }

    /// Returns `(r, g, b, a)` in `0.0..=1.0`.
    #[inline]
    pub fn to_f64(self) -> (f64, f64, f64, f64) {
        let c = self.0;
        (
            (c >> 24) as f64 / 255.0,
            ((c >> 16) & 0xff) as f64 / 255.0,
            ((c >> 8) & 0xff) as f64 / 255.0,
            (c & 0xff) as f64 / 255.0,
        )
    }

    /// Returns true if the alpha component is zero.
    #[inline]
    pub const fn is_transparent(self) -> bool {
        self.0 & 0xff == 0
    }

    /// Parses a CSS color: hex, `rgb()` / `rgba()`, `hsl()` / `hsla()`,
    /// `oklch()`, `oklab()`, a CSS named color or a `color-mix()` of any of
    /// them (color functions nested at most 64 deep).
    pub fn parse(s: &str) -> Option<Color> {
        crate::css::color(s)
    }
}

/// Horizontal alignment of a text block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    /// Natural alignment for the writing direction.
    #[default]
    Auto,
    /// Left aligned.
    Left,
    /// Centered.
    Center,
    /// Right aligned.
    Right,
    /// Justified.
    Justify,
}

/// `verticalAlign`: where an element inside a `<Text>` (an inline
/// attachment) sits in its line, as CSS's `vertical-align` places a
/// replaced inline box. The font it is measured against is the text's
/// around the attachment; the line grows to hold the attachment wherever
/// it reaches past that font (`TextAttachment::extent`).
///
/// On a nested `<Text>` (a span) only the values that move a baseline
/// apply: [`Self::Sub`], [`Self::Super`], [`Self::Length`] and
/// [`Self::Percent`] raise or
/// lower the span's characters from its parent's baseline
/// ([`crate::text::ResolvedTextStyle::baseline_shift`]), as CSS shifts an
/// inline box. A span takes the others as the baseline, as CSS aligns an
/// inline box by the line's strut it does not have here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VerticalAlign {
    /// `baseline`: its bottom on the baseline.
    #[default]
    Baseline,
    /// `text-top`: its top at the top of the font (its ascent).
    TextTop,
    /// `text-bottom`: its bottom at the bottom of the font (its descent).
    TextBottom,
    /// `middle`: its middle half the font's x height above the baseline.
    Middle,
    /// `sub`: its baseline lowered to a subscript's, a fifth of the
    /// parent's font size and a point below the parent's baseline (rounded
    /// down to whole points, as browsers lower it).
    Sub,
    /// `super`: its baseline raised to a superscript's, a third of the
    /// parent's font size and a point above the parent's baseline (rounded
    /// down to whole points, as browsers raise it).
    Super,
    /// A length (`verticalAlign: 4`, `"0.25rem"`): its baseline that far
    /// above the parent's (negative: below).
    Length(Points),
    /// A percentage (`"-20%"`): its baseline raised by that fraction of
    /// the line height of what it is set on, as CSS's (`0.5` is 50%).
    Percent(Percentage),
}

impl VerticalAlign {
    /// The value named by CSS keyword `name`.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "baseline" => Self::Baseline,
            "text-top" => Self::TextTop,
            "text-bottom" => Self::TextBottom,
            "middle" => Self::Middle,
            "sub" => Self::Sub,
            "super" => Self::Super,
            _ => return None,
        })
    }

    /// How far it raises the baseline of what it is set on above its
    /// parent's (negative: lowers it): `parent_font_size` is the font size
    /// around it (what [`Self::Sub`] and [`Self::Super`] are measured in),
    /// `line_height` its own line height (what a percentage is of).
    /// `None` for the values that place by the font's edges instead
    /// (`text-top`, `text-bottom`, `middle`); zero for `baseline`.
    pub fn baseline_shift(self, parent_font_size: Points, line_height: Points) -> Option<Points> {
        Some(match self {
            Self::Baseline => Points::ZERO,
            Self::TextTop | Self::TextBottom | Self::Middle => return None,
            // Blink's and WebKit's offsets, in whole points.
            Self::Super => Points((parent_font_size.0 / 3.0).floor() + 1.0),
            Self::Sub => Points(-((parent_font_size.0 / 5.0).floor() + 1.0)),
            Self::Length(l) => l,
            Self::Percent(p) => p.of(line_height),
        })
    }
}

/// A font family name, interned: copying and comparing one is free, so
/// resolved text styles stay `Copy` and cheap to hash.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontFamily(u32);

static FAMILIES: std::sync::Mutex<Vec<std::sync::Arc<str>>> = std::sync::Mutex::new(Vec::new());

impl FontFamily {
    /// Interns `name`. Apps use a handful of families, so the table is a
    /// small vector scanned linearly.
    pub fn new(name: &str) -> FontFamily {
        let mut families = FAMILIES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = families.iter().position(|f| &**f == name) {
            return FontFamily(i as u32);
        }
        families.push(name.into());
        FontFamily(families.len() as u32 - 1)
    }

    /// The family name.
    pub fn name(self) -> std::sync::Arc<str> {
        FAMILIES.lock().unwrap_or_else(|e| e.into_inner())[self.0 as usize].clone()
    }
}

impl std::fmt::Debug for FontFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontFamily({:?})", self.name())
    }
}

/// A family of a `fontFamily` list ([`font_families`]). More generic
/// families (`cursive`, `fantasy`) may be added: match with a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FamilyName<'a> {
    /// The system font: `system-ui`, `sans-serif`, `ui-sans-serif`,
    /// `-apple-system`, `BlinkMacSystemFont`.
    System,
    /// The system's serif: `serif`, `ui-serif`.
    Serif,
    /// The system's monospace font: `monospace`, `ui-monospace`.
    Monospace,
    /// The system's rounded font (`ui-rounded`), where it has one.
    Rounded,
    /// A family installed on the device or registered by the app.
    Named(&'a str),
}

/// A family of a `fontFamily` list: a bare generic name is a keyword in any
/// case (`Monospace`), as CSS keywords are and as [`css_font_families`]
/// writes it; a quoted one always names a family.
fn family_name(name: &str, quoted: bool) -> FamilyName<'_> {
    const GENERIC: [(&str, FamilyName<'static>); 10] = [
        ("system-ui", FamilyName::System),
        ("sans-serif", FamilyName::System),
        ("ui-sans-serif", FamilyName::System),
        ("-apple-system", FamilyName::System),
        ("BlinkMacSystemFont", FamilyName::System),
        ("serif", FamilyName::Serif),
        ("ui-serif", FamilyName::Serif),
        ("monospace", FamilyName::Monospace),
        ("ui-monospace", FamilyName::Monospace),
        ("ui-rounded", FamilyName::Rounded),
    ];
    if quoted {
        return FamilyName::Named(name);
    }
    GENERIC
        .iter()
        .find(|(keyword, _)| keyword.eq_ignore_ascii_case(name))
        .map_or(FamilyName::Named(name), |(_, family)| *family)
}

/// Scans a quoted `fontFamily` item after its opening `quote`: returns the
/// unescaped, trimmed family name (borrowing when no `\` escape appears) and
/// the slice after the closing quote (or `""` if unclosed).
fn unquote_family(body: &str, quote: char) -> (std::borrow::Cow<'_, str>, &str) {
    let mut escaped = false;
    let mut has_escapes = false;
    let mut end = body.len();
    let mut after = "";
    for (i, c) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            has_escapes = true;
        } else if c == quote {
            end = i;
            after = &body[i + c.len_utf8()..];
            break;
        }
    }
    let raw = &body[..end];
    if !has_escapes {
        return (std::borrow::Cow::Borrowed(raw.trim()), after);
    }
    let mut decoded = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next) => decoded.push(next),
                None => decoded.push('\\'),
            }
        } else {
            decoded.push(c);
        }
    }
    let trimmed = decoded.trim();
    if trimmed.len() == decoded.len() {
        (std::borrow::Cow::Owned(decoded), after)
    } else {
        (std::borrow::Cow::Owned(trimmed.to_owned()), after)
    }
}

/// The families of a `fontFamily` value, most preferred first, as CSS lists
/// them: names separated by commas, each trimmed and unquoted
/// (`"Inter, \"Noto Sans SC\", sans-serif"`), the generic families as
/// [`FamilyName`]'s. A quoted name runs to its closing quote, commas and all
/// (`'ACME, Inc'`), and is always a family's name: a quoted `"serif"` names a
/// family called serif, as in CSS. Text is set in the first family a
/// platform has, and a character that family lacks in the next that has it.
/// This borrowed iterator preserves the input slices; platform lookup uses
/// [`for_each_font_family`] to decode escapes into temporary storage.
#[inline]
pub fn font_families(value: &str) -> impl Iterator<Item = FamilyName<'_>> {
    let mut rest = value;
    std::iter::from_fn(
        #[inline(always)]
        move || {
            loop {
                rest = rest.trim_start();
                if rest.is_empty() {
                    return None;
                }
                let (family, quoted) = if let Some(q @ ('"' | '\'')) = rest.chars().next() {
                    // To the closing quote (or the end, unclosed); what follows it
                    // up to the next comma is not part of the name.
                    let body = &rest[1..];
                    let end = body.find(q).unwrap_or(body.len());
                    let after = body.get(end + 1..).unwrap_or("");
                    rest = after.find(',').map_or("", |i| &after[i + 1..]);
                    (body[..end].trim(), true)
                } else {
                    let end = rest.find(',').unwrap_or(rest.len());
                    let name = rest[..end].trim_end();
                    rest = rest.get(end + 1..).unwrap_or("");
                    (name, false)
                };
                if family.is_empty() {
                    continue;
                }
                return Some(family_name(family, quoted));
            }
        },
    )
}

/// Resolves font names while temporary decoded storage is alive. Intended
/// for platform font lookup; only quoted backslash escapes allocate.
#[doc(hidden)]
#[inline]
pub fn for_each_font_family(value: &str, mut resolve: impl FnMut(FamilyName<'_>)) {
    if value.is_empty() {
        return;
    }
    let mut rest = value;
    loop {
        rest = trim_family_start(rest);
        if rest.is_empty() {
            return;
        }
        let (family, quoted) = if let Some(q @ ('"' | '\'')) = rest.chars().next() {
            let body = &rest[1..];
            let end = body.find(q).unwrap_or(body.len());
            if body.as_bytes()[..end].contains(&b'\\') {
                rest = resolve_escaped_family(body, q, &mut resolve);
                continue;
            }
            let after = body.get(end + 1..).unwrap_or("");
            rest = after.find(',').map_or("", |i| &after[i + 1..]);
            (trim_family_start(trim_family_end(&body[..end])), true)
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let name = trim_family_end(&rest[..end]);
            rest = rest.get(end + 1..).unwrap_or("");
            (name, false)
        };
        if !family.is_empty() {
            resolve(family_name(family, quoted));
        }
    }
}

// Font names are normally ASCII; preserve Unicode whitespace at either edge.
#[inline]
fn trim_family_start(value: &str) -> &str {
    let value = value.trim_ascii_start();
    if value
        .as_bytes()
        .first()
        .is_some_and(|b| !b.is_ascii() || *b == 0x0b)
    {
        value.trim_start()
    } else {
        value
    }
}

#[inline]
fn trim_family_end(value: &str) -> &str {
    let value = value.trim_ascii_end();
    if value
        .as_bytes()
        .last()
        .is_some_and(|b| !b.is_ascii() || *b == 0x0b)
    {
        value.trim_end()
    } else {
        value
    }
}

#[cold]
fn resolve_escaped_family<'a>(
    body: &'a str,
    quote: char,
    resolve: &mut impl FnMut(FamilyName<'_>),
) -> &'a str {
    let (name, after) = unquote_family(body, quote);
    if !name.is_empty() {
        resolve(FamilyName::Named(&name));
    }
    after.find(',').map_or("", |i| &after[i + 1..])
}

/// Whether `name` is a CSS generic family (CSS Fonts 4) or system font keyword
/// that stays bare unless originally quoted.
pub(crate) fn is_css_generic_keyword(name: &str) -> bool {
    const KEYWORDS: [&str; 15] = [
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "ui-serif",
        "ui-sans-serif",
        "ui-monospace",
        "ui-rounded",
        "math",
        "emoji",
        "fangsong",
        "-apple-system",
        "BlinkMacSystemFont",
    ];
    KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(name))
}

/// Formats a `fontFamily` value as a CSS family list: generic keywords stay
/// bare and named families are quoted and CSS-escaped (`"SF Mono", "Menlo",
/// monospace`, or `""` when `value` names no family), so a list embedded in a
/// CSS `font` shorthand round-trips through [`for_each_font_family`] and
/// [`crate::canvas::CanvasFont::parse`] with commas, quotes and backslashes
/// intact (`'ACME, Inc'`, `'A"B'`).
pub fn css_font_families(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    let mut rest = value;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let (family, quoted) = if let Some(q @ ('"' | '\'')) = rest.chars().next() {
            let (name, after) = unquote_family(&rest[q.len_utf8()..], q);
            rest = after.find(',').map_or("", |i| &after[i + 1..]);
            (name, true)
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let name = rest[..end].trim_end();
            rest = rest.get(end + 1..).unwrap_or("");
            (std::borrow::Cow::Borrowed(name), false)
        };
        if family.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        if !quoted && is_css_generic_keyword(&family) {
            out.push_str(&family);
        } else {
            out.push('"');
            for c in family.chars().filter(|c| !c.is_control()) {
                if c == '"' || c == '\\' {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        }
    }
    out
}

/// Lines drawn through or under text (`textDecorationLine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextDecoration {
    /// Underline.
    pub underline: bool,
    /// Strikethrough.
    pub line_through: bool,
}

impl TextDecoration {
    /// True if no line is drawn.
    #[inline]
    pub const fn is_none(self) -> bool {
        !self.underline && !self.line_through
    }

    /// Where a solid underline goes in text of `size` when no
    /// `underlineOffset` is set, as the browser draws it
    /// (`text-underline-position: auto`, WebKit's rule): its thickness is
    /// `thickness`, or a sixteenth of the size without one
    /// (`text-decoration-thickness: auto`), and its top edge
    /// `max(1, ceil(thickness / 2))` points below the baseline. Returns
    /// that top (y down) and the thickness.
    ///
    /// Not the font's own `underlinePosition`, which AppKit uses: fonts
    /// put it 0.07–0.16 em down, about 0.08 em lower than browsers at
    /// 48 pt, and a CJK fallback font's lower one would move the line of a
    /// mixed run. Descenders that cross the line break it ([`SkipInk`]).
    /// Every backend that draws underlines itself follows this; apps do
    /// not call it.
    #[doc(hidden)]
    pub fn auto_underline(size: f32, thickness: Option<f32>) -> (f32, f32) {
        let thickness = thickness
            .filter(|t| *t > 0.0)
            .unwrap_or(size.max(0.0) / 16.0);
        ((thickness / 2.0).ceil().max(1.0), thickness)
    }
}

/// How a solid underline skips the ink of the glyphs it runs under, as
/// browsers (`text-decoration-skip-ink: auto`) and CoreText draw it: the
/// line stays where it is ([`TextDecoration::auto_underline`] or
/// `underlineOffset`), and breaks where a glyph's outline crosses it, so the descenders of
/// `g j p q y` are drawn over a gap instead of through the line.
///
/// A backend collects, for each glyph, where its outline crosses the band
/// [`SkipInk::band`] around the line ([`SkipInk::segment`] per outline
/// segment), widens each crossing by [`SkipInk::pad`], and draws the
/// pieces of the line [`SkipInk::pieces`] leaves. Apps do not call it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkipInk {
    /// Top of the band glyph outlines are tested against, y down from the
    /// baseline.
    pub top: f32,
    /// Bottom of the band.
    pub bottom: f32,
    /// How far each crossing is widened on both sides.
    pub pad: f32,
}

impl SkipInk {
    /// Clearance between the line and the ink it skips, in ems of the
    /// glyphs' font (Chrome and CoreText leave about this much).
    pub const PAD_EM: f32 = 0.08;

    /// The band for a line whose top edge is `top` below the baseline
    /// (y down) and `thickness` thick, in a font of `size`: the line
    /// itself, as Blink tests glyphs against it. Growing it upward would
    /// catch the bowls of `o e s c` and the bottoms of CJK ideographs that
    /// dip just under the baseline and break ordinary words; the clearance
    /// only widens each crossing sideways.
    pub fn band(top: f32, thickness: f32, size: f32) -> Self {
        Self {
            top,
            bottom: top + thickness,
            pad: size * Self::PAD_EM,
        }
    }

    /// Where the outline segment `(x0, y0)..(x1, y1)` (y down from the
    /// baseline) lies inside the band: its left and right x, if any part
    /// of it does. The crossing of a closed outline with the band spans
    /// from the least to the greatest of these over its segments.
    pub fn segment(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(f32, f32)> {
        let (lo, hi) = (y0.min(y1), y0.max(y1));
        if hi < self.top || lo > self.bottom {
            return None;
        }
        if hi - lo <= f32::EPSILON {
            return Some((x0.min(x1), x0.max(x1)));
        }
        let at = |y: f32| x0 + (x1 - x0) * (y - y0) / (y1 - y0);
        let (a, b) = (at(lo.max(self.top)), at(hi.min(self.bottom)));
        Some((a.min(b), a.max(b)))
    }

    /// Whether the line is drawn across a glyph `advance` wide in a font
    /// of `size` instead of breaking around it: a full-em glyph (CJK
    /// ideographs, kana, hangul, full-width forms), as WebKit draws
    /// ideographic scripts over (their bottoms sit on the line by design,
    /// breaking it would cut under every character). Latin glyphs that
    /// wide (`M`, `W`) have no descenders to skip.
    pub fn draws_over(advance: f32, size: f32) -> bool {
        size > 0.0 && advance >= size * 0.9
    }

    /// Adds the crossing `span` of one glyph (its own left and right x)
    /// to `gaps`, widened by the clearance.
    pub fn push(&self, gaps: &mut Vec<(f32, f32)>, span: Option<(f32, f32)>) {
        if let Some((l, r)) = span {
            gaps.push((l - self.pad, r + self.pad));
        }
    }

    /// What is left of the line `left..right` outside `gaps` (in any
    /// order, may overlap): its pieces, left to right. Pieces shorter than
    /// half a point are dropped, as browsers drop slivers between close
    /// descenders.
    pub fn pieces(left: f32, right: f32, gaps: &mut [(f32, f32)]) -> Vec<(f32, f32)> {
        gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out = Vec::new();
        let mut at = left;
        for &(l, r) in gaps.iter() {
            if r <= at {
                continue;
            }
            if l >= right {
                break;
            }
            if l - at >= 0.5 {
                out.push((at, l));
            }
            at = at.max(r);
        }
        if right - at >= 0.5 {
            out.push((at, right));
        }
        out
    }
}

/// How decoration lines are drawn (`textDecorationStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DecorationStyle {
    /// One solid line (default).
    #[default]
    Solid,
    /// Two lines.
    Double,
    /// Dots.
    Dotted,
    /// Dashes.
    Dashed,
    /// A wavy line.
    Wavy,
}

/// Where the dashes of a dashed decoration line go: dashes three times the
/// line's thickness long, with gaps near twice it, widened or narrowed so
/// that the line starts and ends with a whole dash, as browsers draw
/// `text-decoration-style: dashed`. A line too short for two dashes is
/// drawn whole.
///
/// Every backend that draws decoration lines itself lays its dashes out
/// with this, over each line [`decoration_strokes`] finds; apps do not use
/// it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DecorationDashes {
    /// The length of a dash.
    pub dash: Points,
    /// The room between two dashes (0 for a line drawn whole).
    pub gap: Points,
    /// How many dashes there are (1 for a line drawn whole).
    pub count: u32,
}

impl DecorationDashes {
    /// The dashes of a line `length` long and `thickness` thick.
    pub fn new(length: Points, thickness: Points) -> Self {
        let (length, thickness) = (length.0, thickness.0);
        let (dash, gap) = (3.0 * thickness, 2.0 * thickness);
        // Also a line of no length or thickness, or NaN.
        if !(dash > 0.0 && length > 2.0 * dash) {
            return Self {
                dash: Points(length.max(0.0)),
                gap: Points::ZERO,
                count: 1,
            };
        }
        // As many dashes as fit with gaps of at least `gap`, or one more
        // with narrower gaps: whichever gaps are nearer `gap`, the narrower
        // on a tie (Chromium's `SelectBestDashGap`). The line starting and
        // ending with a dash has one gap fewer than dashes.
        let fewer = ((length + gap) / (dash + gap)).floor();
        let wider = if fewer > 1.0 {
            (length - fewer * dash) / (fewer - 1.0)
        } else {
            f32::INFINITY
        };
        let narrower = (length - (fewer + 1.0) * dash) / fewer;
        let (count, gap) = if narrower <= 0.0 || (wider - gap).abs() < (narrower - gap).abs() {
            (fewer, wider)
        } else {
            (fewer + 1.0, narrower)
        };
        Self {
            dash: Points(dash),
            gap: Points(gap),
            count: count as u32,
        }
    }

    /// The dashes, from the line's start, cut to `from..to`: all of them
    /// for `0.0..length`, or those of a stretch of the line drawn by
    /// itself, as the text of one font in a span of several, so that the
    /// dashes run on across the stretches.
    pub fn within(self, from: Points, to: Points) -> impl Iterator<Item = (Points, Points)> {
        let (from, to, dash) = (from.0, to.0, self.dash.0);
        let pitch = dash + self.gap.0;
        // The first dash ending past `from`.
        let first = if pitch > 0.0 {
            ((from - dash) / pitch).ceil().max(0.0) as u32
        } else {
            0
        };
        (first..self.count)
            .map(move |i| {
                let start = i as f32 * pitch;
                (start.max(from), (start + dash).min(to))
            })
            .take_while(move |&(start, _)| start < to)
            .filter(|&(start, end)| end > start)
            .map(|(start, end)| (Points(start), Points(end)))
    }
}

/// Calls `stroke` with each run of `pieces` (in drawing order) that makes
/// one decoration line, with the line's left and right edges: pieces of the
/// same key side by side, as the runs a span's text is drawn in when it
/// takes several fonts, make one line, so that its dashes run on across
/// them ([`DecorationDashes::within`]). `key` gives a piece's key (its
/// span, and its line if pieces of several lines are drawn together) and
/// its left and right edges.
///
/// Backends that draw a span's decorations a run at a time use this; apps
/// do not.
#[doc(hidden)]
pub fn decoration_strokes<'a, T, K: PartialEq>(
    pieces: &'a [T],
    key: impl Fn(&'a T) -> (K, Points, Points),
    mut stroke: impl FnMut(&'a [T], Points, Points),
) {
    // Runs are laid side by side; a little room for rounding.
    const TOUCH: f32 = 0.5;
    let mut i = 0;
    while let Some(piece) = pieces.get(i) {
        let (k, mut left, mut right) = key(piece);
        let mut j = i + 1;
        while let Some(next) = pieces.get(j) {
            let (next_key, l, r) = key(next);
            // After it or, right to left, before it.
            if next_key != k || ((l - right).0.abs() > TOUCH && (r - left).0.abs() > TOUCH) {
                break;
            }
            left = Points(left.0.min(l.0));
            right = Points(right.0.max(r.0));
            j += 1;
        }
        stroke(&pieces[i..j], left, right);
        i = j;
    }
}

/// How glyph edges are smoothed (`fontSmoothing`, CSS's
/// `-webkit-font-smoothing`). Only macOS smooths fonts, so elsewhere both
/// values draw alike, as in browsers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum FontSmoothing {
    /// The platform's text rendering (default), including macOS's stem darkening.
    #[default]
    Auto,
    /// Grayscale antialiasing without stem darkening: lighter strokes on macOS.
    Antialiased,
}

/// Case changes applied to text (`textTransform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextTransform {
    /// As written.
    #[default]
    None,
    /// UPPER CASE.
    Uppercase,
    /// lower case.
    Lowercase,
    /// First Letter Of Each Word.
    Capitalize,
}

impl TextTransform {
    /// Applies the transform to `s`.
    pub fn apply<'a>(self, s: &'a str) -> std::borrow::Cow<'a, str> {
        match self {
            TextTransform::None => s.into(),
            TextTransform::Uppercase => s.to_uppercase().into(),
            TextTransform::Lowercase => s.to_lowercase().into(),
            TextTransform::Capitalize => capitalize(s).into(),
        }
    }
}

/// `text-transform: capitalize`: the first letter of each word in upper
/// case. Words are the browsers': any punctuation, symbol or space ends one
/// (`big-world`, `and/or`, `e.g.`), except an apostrophe or a middle dot
/// right after a letter (`it's`), `_` and the characters that show nothing
/// inside a word (a soft hyphen, a joiner). A Chinese character or kana is a word
/// of its own.
fn capitalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    // The last character was in a word, and was a letter or digit of it.
    let (mut inside, mut letter) = (false, false);
    for c in s.chars() {
        if c.is_alphanumeric() {
            if inside {
                out.push(c);
            } else {
                // `\u{DF}` is `Ss` at the start of a word, not `SS`.
                let mut upper = c.to_uppercase();
                out.extend(upper.next());
                out.extend(upper.flat_map(char::to_lowercase));
            }
            inside = !is_cjk(c);
            letter = inside;
        } else {
            out.push(c);
            match c {
                '\'' | '\u{2019}' | '\u{B7}' => inside = letter,
                // Neither ends a word nor starts one: `e_f`, `_foo`.
                '_' => {}
                _ if is_joined(c) => continue,
                _ => inside = false,
            }
            letter = false;
        }
    }
    out
}

/// A character of a script written without spaces and case, a word by itself.
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
}

/// A combining mark or an invisible character that does not end a word.
fn is_joined(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{300}'..='\u{36F}' | '\u{200C}' | '\u{200D}' | '\u{2060}'
        | '\u{FE00}'..='\u{FE0F}')
}

/// Where text that does not fit `numberOfLines` is cut (`textOverflow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PropEnum)]
pub enum EllipsizeMode {
    /// "Lorem ips…" (default).
    #[default]
    Tail,
    /// "…sum dolor".
    Head,
    /// "Lorem…dolor".
    Middle,
    /// Cut without an ellipsis.
    Clip,
}

/// The corner radii of a view, clockwise from the top left: a
/// [`Corners<Points>`] with the curve they are drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadii {
    /// Top left.
    pub top_left: Points,
    /// Top right.
    pub top_right: Points,
    /// Bottom right.
    pub bottom_right: Points,
    /// Bottom left.
    pub bottom_left: Points,
    /// `borderCurve: "continuous"`: corners whose curvature grows from the
    /// edges (iOS app icons) instead of circular arcs; see [`crate::shape`].
    pub continuous: bool,
}

impl CornerRadii {
    /// The same circular radius on every corner.
    pub const fn all(r: Points) -> Self {
        Self {
            top_left: r,
            top_right: r,
            bottom_right: r,
            bottom_left: r,
            continuous: false,
        }
    }

    /// Circular corners with these radii.
    pub const fn circular(corners: Corners<Points>) -> Self {
        Self {
            top_left: corners.top_left,
            top_right: corners.top_right,
            bottom_right: corners.bottom_right,
            bottom_left: corners.bottom_left,
            continuous: false,
        }
    }

    /// The radii, without the curve.
    #[inline]
    pub const fn corners(self) -> Corners<Points> {
        Corners {
            top_left: self.top_left,
            top_right: self.top_right,
            bottom_right: self.bottom_right,
            bottom_left: self.bottom_left,
        }
    }

    /// `[top_left, top_right, bottom_right, bottom_left]`.
    #[inline]
    pub const fn to_array(self) -> [Points; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    /// True if no corner is rounded.
    #[inline]
    pub fn is_zero(&self) -> bool {
        self.to_array().iter().all(|&r| r <= Points::ZERO)
    }

    /// The radius shared by every rounded corner, if they all share one.
    /// Platforms render such shapes with a single radius plus a mask of
    /// the rounded corners (no paths).
    pub fn shared(&self) -> Option<Points> {
        let mut shared = Points::ZERO;
        for r in self.to_array() {
            if r > Points::ZERO {
                if shared > Points::ZERO && r != shared {
                    return None;
                }
                shared = r;
            }
        }
        Some(shared)
    }

    /// Scales the radii down so adjacent corners do not overlap on a box
    /// of `size` (CSS rule).
    pub fn fit(self, size: Size<Points>) -> Self {
        let ratio = |side: Points, a: Points, b: Points| {
            if a + b > side { side / (a + b) } else { 1.0 }
        };
        let (width, height) = (size.width, size.height);
        let f = ratio(width, self.top_left, self.top_right)
            .min(ratio(width, self.bottom_left, self.bottom_right))
            .min(ratio(height, self.top_left, self.bottom_left))
            .min(ratio(height, self.top_right, self.bottom_right))
            .max(0.0);
        if f >= 1.0 {
            return self;
        }
        Self {
            top_left: self.top_left * f,
            top_right: self.top_right * f,
            bottom_right: self.bottom_right * f,
            bottom_left: self.bottom_left * f,
            ..self
        }
    }

    /// The radii of a curve `d` inside this one (e.g. the inner edge of a
    /// border).
    pub fn inset(self, d: Points) -> Self {
        Self {
            top_left: (self.top_left - d).max(Points::ZERO),
            top_right: (self.top_right - d).max(Points::ZERO),
            bottom_right: (self.bottom_right - d).max(Points::ZERO),
            bottom_left: (self.bottom_left - d).max(Points::ZERO),
            ..self
        }
    }
}

impl From<CornerRadii> for Corners<Points> {
    fn from(radii: CornerRadii) -> Self {
        radii.corners()
    }
}

/// How borders are drawn (`borderStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderStyle {
    /// A solid line (default).
    #[default]
    Solid,
    /// Dashes.
    Dashed,
    /// Dots.
    Dotted,
}

/// Border widths and colors, per side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Borders {
    /// Widths.
    pub widths: Edges<Points>,
    /// Colors: top, right, bottom, left.
    pub colors: [Color; 4],
    /// Line style.
    pub style: BorderStyle,
}

impl Borders {
    /// No border.
    pub const NONE: Borders = Borders {
        widths: Edges {
            top: Points::ZERO,
            right: Points::ZERO,
            bottom: Points::ZERO,
            left: Points::ZERO,
        },
        colors: [Color::BLACK; 4],
        style: BorderStyle::Solid,
    };

    /// True if some side draws something.
    pub fn is_visible(&self) -> bool {
        let widths = self.widths.to_array();
        (0..4).any(|i| widths[i] > Points::ZERO && !self.colors[i].is_transparent())
    }

    /// `(width, color)` when every side is the same.
    pub fn uniform(&self) -> Option<(Points, Color)> {
        let widths = self.widths.to_array();
        let [w, ..] = widths;
        let [c, ..] = self.colors;
        (widths.iter().all(|&x| x == w) && self.colors.iter().all(|&x| x == c)).then_some((w, c))
    }

    /// The width of side `side`: 0 top, 1 right, 2 bottom, 3 left (the
    /// order of `colors`).
    pub fn width(&self, side: usize) -> Points {
        match side {
            0 => self.widths.top,
            1 => self.widths.right,
            2 => self.widths.bottom,
            _ => self.widths.left,
        }
    }

    fn width_mut(&mut self, side: usize) -> &mut Points {
        match side {
            0 => &mut self.widths.top,
            1 => &mut self.widths.right,
            2 => &mut self.widths.bottom,
            _ => &mut self.widths.left,
        }
    }
}

impl Default for Borders {
    fn default() -> Self {
        Self::NONE
    }
}

/// Visual (non-layout) properties of a native view.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewStyle {
    /// Background fill.
    pub background_color: Color,
    /// `borderRadius`: the radius of corners without their own.
    pub border_radius: Points,
    /// `borderTopLeftRadius` etc.; they override `border_radius`.
    pub corner_radius: Corners<Option<Points>>,
    /// `borderCurve: "continuous"`.
    pub continuous_corners: bool,
    /// Borders (their widths also affect layout).
    pub borders: Borders,
    /// Opacity in `0.0..=1.0`.
    pub opacity: f32,
    /// Clip children to the (rounded) bounds.
    pub overflow_hidden: bool,
    /// Static transform, around the view's center.
    pub transform: Transform,
    /// `tintColor`: recolors an image's opaque pixels.
    pub tint_color: Option<Color>,
    /// `accentColor`: the color a system control shows its state in, which
    /// a native component gets as its `accentColor` prop (a system switch's
    /// track when on, for example); the control's own when `None`.
    pub accent_color: Option<Color>,
    /// Android's material shadow: the node's `android={{ elevation }}` prop,
    /// not a style.
    pub elevation: Points,
    /// `transformOrigin`: the point transforms act around.
    pub transform_origin: TransformOrigin,
    /// `objectPosition`: where an image sits in its box (image views; the
    /// platforms take it from [`crate::mount::ImageOptions::position`]).
    pub object_position: ObjectPosition,
    /// `imageRendering`: how an image is scaled (image views; the
    /// platforms take it from [`crate::mount::ImageOptions::rendering`]).
    #[doc(hidden)]
    pub image_rendering: ImageRendering,
    /// `backfaceVisibility: "hidden"`: invisible when turned away.
    pub backface_hidden: bool,
    /// Layered / inset shadows, gradients and filters.
    pub effects: Option<Arc<Effects>>,
    /// `mixBlendMode`.
    pub blend_mode: BlendMode,
    /// The iOS material from `ios={{ backdropMaterial }}`, projected at mount time.
    pub backdrop_material: BackdropMaterial,
    /// `glassEffect`.
    pub glass_effect: GlassEffect,
    /// Positive merge distance for descendant glass on iOS 26+.
    pub glass_container_spacing: Points,
    /// `glassTintColor`: the tint of `glassEffect`'s native material.
    pub glass_tint_color: Option<Color>,
    /// `glassEffect`'s `interactive`: lets the native material react to presses.
    pub glass_interactive: bool,
    /// The macOS backdrop from `macos={{ backdrop }}`, projected at mount time.
    pub macos_backdrop: Option<MacOsBackdrop>,
    /// The Windows backdrop from `windows={{ backdrop }}`, projected at
    /// mount time.
    pub windows_backdrop: Option<crate::WindowsBackdrop>,
    /// `outline*`.
    pub outline: Outline,
    /// `visibility: "hidden"`: not drawn and not touchable, still laid out.
    pub hidden: bool,
    /// `cursor`.
    pub cursor: Cursor,
    /// `transition*`: style changes animate.
    pub transition: Option<Transition>,
    /// Further disjoint property groups. Use [`Self::transitions`] to read all groups.
    pub additional_transitions: Option<Arc<[Transition]>>,
    /// `animation*`: a keyframe animation runs.
    pub animation: Option<KeyframeAnimation>,
    /// In a terminal, the layout gave the view one row of its
    /// accessibility label in place of its content (an icon button whose
    /// icon a terminal leaves out): the platform draws the label there, and
    /// on no other view. Not a style: the core sets it at mount time,
    /// always `false` off a terminal.
    pub shows_label: bool,
    /// In a terminal, the label the layout gave the view
    /// ([`Self::shows_label`]) is a popup trigger's arrow alone (`▾`): the
    /// words it is flush against (a split button's main action) say what
    /// it opens. Another popup trigger's label is its name and the arrow.
    /// Not a style: the core sets it at mount time, always `false` off a
    /// terminal.
    pub label_arrow_only: bool,
}

/// `transformOrigin`: the point transforms rotate and scale around.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformOrigin {
    /// Horizontal position: from the left edge, or a fraction of the width.
    pub x: DefiniteLength,
    /// Vertical position: from the top edge, or a fraction of the height.
    pub y: DefiniteLength,
    /// Depth.
    pub z: Points,
}

impl Default for TransformOrigin {
    fn default() -> Self {
        Self::CENTER
    }
}

impl TransformOrigin {
    /// The center (the default).
    pub const CENTER: Self = Self {
        x: DefiniteLength::Fraction(Percentage(0.5)),
        y: DefiniteLength::Fraction(Percentage(0.5)),
        z: Points::ZERO,
    };

    /// Offset of the origin from the center of a box of `size`, in the
    /// plane, and its depth.
    pub fn offset(&self, size: Size<Points>) -> (Point<Points>, Points) {
        let at = |len: DefiniteLength, side: Points| {
            len.to_points(AbsoluteLength::Points(side), REM_SIZE) - side / 2.0
        };
        (
            point(at(self.x, size.width), at(self.y, size.height)),
            self.z,
        )
    }

    /// Parses CSS's syntax: one to three of keywords (`left`, `center`,
    /// `right`, `top`, `bottom`), percentages and lengths (`10px` or a
    /// bare number), the third being a depth.
    pub fn parse(s: &str) -> Option<Self> {
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.is_empty() || parts.len() > 3 {
            return None;
        }
        let fraction = |f: f32| DefiniteLength::Fraction(percentage(f));
        let len = |p: &str| -> Option<DefiniteLength> {
            if let Some(pct) = p.strip_suffix('%') {
                return pct.trim().parse::<f32>().ok().map(|v| fraction(v / 100.0));
            }
            css::strip_unit(p, "px")
                .unwrap_or(p)
                .parse::<f32>()
                .ok()
                .map(|v| px(v).into())
        };
        let mut x = None;
        let mut y = None;
        let mut free = Vec::new();
        for &p in parts.iter().take(2) {
            match p {
                "left" => x = Some(fraction(0.0)),
                "right" => x = Some(fraction(1.0)),
                "top" => y = Some(fraction(0.0)),
                "bottom" => y = Some(fraction(1.0)),
                "center" => free.push(fraction(0.5)),
                p => free.push(len(p)?),
            }
        }
        // Unnamed values fill x, then y.
        for v in free {
            if x.is_none() {
                x = Some(v);
            } else if y.is_none() {
                y = Some(v);
            } else {
                return None;
            }
        }
        let z = match parts.get(2) {
            Some(p) => px(css::strip_unit(p, "px").unwrap_or(p).parse::<f32>().ok()?),
            None => Points::ZERO,
        };
        Some(Self {
            x: x.unwrap_or(fraction(0.5)),
            y: y.unwrap_or(fraction(0.5)),
            z,
        })
    }
}

/// One axis of a CSS `<position>`: a distance from the start edge (left,
/// top) or the end edge (right, bottom). Percentages are fractions of the
/// free space: the box's size less the content's (negative when the
/// content overflows), as CSS's `object-position` resolves them.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PositionAxis {
    /// Measured from the end edge (right, bottom) instead of the start.
    pub from_end: bool,
    /// The distance from that edge.
    pub offset: DefiniteLength,
}

impl Default for PositionAxis {
    /// The center.
    fn default() -> Self {
        Self::CENTER
    }
}

impl PositionAxis {
    /// The start edge (`left`, `top`, `0%`).
    pub const START: Self = Self::start(DefiniteLength::Fraction(Percentage(0.0)));
    /// The center (`center`, `50%`).
    pub const CENTER: Self = Self::start(DefiniteLength::Fraction(Percentage(0.5)));
    /// The end edge (`right`, `bottom`, `100%`).
    pub const END: Self = Self::start(DefiniteLength::Fraction(Percentage(1.0)));

    /// `offset` from the start edge.
    pub const fn start(offset: DefiniteLength) -> Self {
        Self {
            from_end: false,
            offset,
        }
    }

    /// `offset` from the end edge.
    pub const fn end(offset: DefiniteLength) -> Self {
        Self {
            from_end: true,
            offset,
        }
    }

    /// Where content starts along this axis, from the box's start edge,
    /// given the `free` space (the box's size less the content's).
    pub fn resolve(&self, free: Points) -> Points {
        let d = self
            .offset
            .to_points(AbsoluteLength::Points(free), REM_SIZE);
        if self.from_end { free - d } else { d }
    }
}

/// `imageRendering`: how an image's pixels are scaled to the size it is
/// drawn at, as CSS's `image-rendering` (`auto` and `pixelated`; other
/// values are rejected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum ImageRendering {
    /// Smoothly (the platform's filtering), the default.
    #[default]
    Auto,
    /// Each pixel becomes a sharp square (nearest neighbor): pixel art,
    /// sprite sheets and dot-matrix glyphs stay crisp when enlarged.
    Pixelated,
}

impl ImageRendering {
    /// Whether it samples the nearest pixel.
    pub fn is_pixelated(self) -> bool {
        self == ImageRendering::Pixelated
    }
}

/// `objectPosition`: where an image sits in its box once
/// `objectFit` / `object-*` has sized it, as CSS's `object-position`
/// places it (the center by default). The parts of a covering image
/// outside the box are cropped.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct ObjectPosition {
    /// Horizontal.
    pub x: PositionAxis,
    /// Vertical.
    pub y: PositionAxis,
}

impl ObjectPosition {
    /// The center (the default).
    pub const CENTER: Self = Self {
        x: PositionAxis::CENTER,
        y: PositionAxis::CENTER,
    };

    /// A position of two axes.
    pub const fn new(x: PositionAxis, y: PositionAxis) -> Self {
        Self { x, y }
    }

    /// Parses CSS's `<position>` as `object-position` takes it: one or two
    /// keywords, percentages or lengths (`top`, `left bottom`, `25% 75%`,
    /// `10px 0`), or edges with offsets (`right 10px bottom 20%`).
    pub fn parse(s: &str) -> Option<Self> {
        css::object_position(s)
    }

    /// The top left corner of content of `content` size placed in a box of
    /// `size`.
    pub fn place(&self, size: Size<Points>, content: Size<Points>) -> Point<Points> {
        point(
            self.x.resolve(size.width - content.width),
            self.y.resolve(size.height - content.height),
        )
    }
}

impl std::fmt::Display for ObjectPosition {
    /// CSS's four-value form (`left 50% top 10px`), which every position
    /// can be written in.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let length = |l: DefiniteLength| match l {
            DefiniteLength::Absolute(a) => format!("{}px", a.to_points(REM_SIZE).0),
            DefiniteLength::Fraction(p) => format!("{}%", p.0 * 100.0),
        };
        write!(
            f,
            "{} {} {} {}",
            if self.x.from_end { "right" } else { "left" },
            length(self.x.offset),
            if self.y.from_end { "bottom" } else { "top" },
            length(self.y.offset),
        )
    }
}

/// CSS OpenType feature settings, interned so text styles stay cheap to copy
/// and hash. The empty list (`normal`) resets inherited settings. Tag lookup,
/// effective features and CSS serialization are backend SPI, not app API.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontFeatureSettings(u32);

type Feature = ([u8; 4], u32);

struct InternedFeatures {
    entries: &'static [Feature],
    css: &'static str,
}

#[derive(Default)]
struct FeatureTable {
    ids: HashMap<&'static [Feature], FontFeatureSettings>,
    values: Vec<InternedFeatures>,
}

static FEATURES: LazyLock<Mutex<FeatureTable>> =
    LazyLock::new(|| Mutex::new(FeatureTable::default()));

/// Splits CSS's quoted four-byte tags with their values: the grammar of
/// `font-feature-settings` and `font-variation-settings`. `value` reads what
/// follows a tag (`""` when nothing does).
fn tagged_settings(input: &str, value: impl Fn(&str) -> Option<u32>) -> Option<Vec<Feature>> {
    let whitespace = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
    let mut rest = input.trim_matches(whitespace);
    let mut features = Vec::new();
    loop {
        let quote = *rest.as_bytes().first()?;
        if !matches!(quote, b'\'' | b'"') {
            return None;
        }
        let mut bytes = rest.bytes().skip(1).peekable();
        let mut tag = [0; 4];
        let mut len = 0;
        loop {
            let mut b = bytes.next()?;
            if b == quote {
                break;
            }
            if b == b'\\' {
                b = bytes.next()?;
                // Escaped CSS newlines contribute no character to the tag.
                if matches!(b, b'\n' | b'\r' | 12) {
                    if b == b'\r' && bytes.peek() == Some(&b'\n') {
                        bytes.next();
                    }
                    continue;
                }
                if b.is_ascii_hexdigit() {
                    let mut code = (b as char).to_digit(16)?;
                    for _ in 1..6 {
                        if !bytes.peek().is_some_and(u8::is_ascii_hexdigit) {
                            break;
                        }
                        code = code * 16 + (bytes.next()? as char).to_digit(16)?;
                    }
                    if bytes
                        .peek()
                        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 12))
                        && bytes.next() == Some(b'\r')
                        && bytes.peek() == Some(&b'\n')
                    {
                        bytes.next();
                    }
                    b = u8::try_from(code).ok()?;
                }
            }
            if !b.is_ascii_alphanumeric() && b != b'_' {
                return None;
            }
            *tag.get_mut(len)? = b;
            len += 1;
        }
        if len != tag.len() {
            return None;
        }
        rest = rest[rest.len() - bytes.count()..].trim_start_matches(whitespace);
        let end = rest.find(',').unwrap_or(rest.len());
        let value = value(rest[..end].trim_matches(whitespace))?;
        features.push((tag, value));
        if end == rest.len() {
            break;
        }
        rest = rest[end + 1..].trim_start_matches(whitespace);
    }
    Some(features)
}

/// CSS's `font-variation-settings`: a variable font's axes and their values,
/// interned as [`FontFeatureSettings`] are. The empty list (`normal`) resets
/// inherited settings.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontVariationSettings(u32);

#[derive(Default)]
struct VariationTable {
    /// By the axes and their values' bits.
    ids: HashMap<&'static [Feature], FontVariationSettings>,
    values: Vec<InternedVariations>,
}

struct InternedVariations {
    axes: &'static [([u8; 4], f32)],
    css: &'static str,
}

static VARIATIONS: LazyLock<Mutex<VariationTable>> =
    LazyLock::new(|| Mutex::new(VariationTable::default()));

impl FontVariationSettings {
    /// Parses CSS: quoted axis tags (four ASCII letters, digits or
    /// underscores), each followed by a number, separated by commas; or
    /// `normal`. A repeated axis takes its last value.
    pub fn parse(input: &str) -> Option<Self> {
        if input.len() > FontFeatureSettings::MAX_INPUT_BYTES {
            return None;
        }
        if input.trim().eq_ignore_ascii_case("normal") {
            return Some(Self::default());
        }
        let axes = tagged_settings(input, |value| {
            // `-0` is `0`; no `inf`, `nan` or missing number.
            let value: f32 = value.parse().ok()?;
            value.is_finite().then_some((value + 0.0).to_bits())
        })?;
        let axes: BTreeMap<_, _> = axes.into_iter().collect();
        let entries: Vec<Feature> = axes.into_iter().collect();
        let mut table = VARIATIONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = table.ids.get(entries.as_slice()) {
            return Some(id);
        }
        let id = Self(u32::try_from(table.values.len()).ok()?.checked_add(1)?);
        let axes: Vec<_> = entries
            .iter()
            .map(|&(tag, value)| (tag, f32::from_bits(value)))
            .collect();
        let css: Vec<_> = axes
            .iter()
            .map(|(tag, value)| format!("\"{}\" {value}", tag.escape_ascii()))
            .collect();
        // For the process's lifetime, as `FontFeatureSettings::intern`.
        table.values.push(InternedVariations {
            axes: Box::leak(axes.into_boxed_slice()),
            css: Box::leak(css.join(", ").into_boxed_str()),
        });
        table.ids.insert(Box::leak(entries.into_boxed_slice()), id);
        Some(id)
    }

    /// The axes and their values, by tag.
    pub fn axes(self) -> &'static [([u8; 4], f32)] {
        if self.0 == 0 {
            return &[];
        }
        VARIATIONS.lock().unwrap_or_else(|e| e.into_inner()).values[self.0 as usize - 1].axes
    }

    /// The canonical CSS.
    pub fn css(self) -> &'static str {
        if self.0 == 0 {
            return "normal";
        }
        VARIATIONS.lock().unwrap_or_else(|e| e.into_inner()).values[self.0 as usize - 1].css
    }
}

impl std::fmt::Debug for FontVariationSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontVariationSettings({:?})", self.css())
    }
}

impl FontFeatureSettings {
    const MAX_INPUT_BYTES: usize = 1024;
    // Each canonical entry takes at least 10 bytes including the separator,
    // except the last one, which needs no separator.
    const MAX_DISTINCT_TAGS: usize = (Self::MAX_INPUT_BYTES + 2) / 10;

    /// Interns a list of OpenType feature tags and values. Tags are four ASCII
    /// letters, digits or underscores, and values are at most `i32::MAX`, as
    /// required by the portable native syntax. Repeated tags use the last value;
    /// an empty list is `normal`. The canonical CSS representation must fit in
    /// 1024 bytes, so every constructed value can also be parsed from CSS.
    pub fn new(features: &[([u8; 4], u32)]) -> Option<Self> {
        let mut canonical = BTreeMap::new();
        for &(tag, value) in features {
            if !tag.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
                || value > i32::MAX as u32
            {
                return None;
            }
            if canonical.len() == Self::MAX_DISTINCT_TAGS && !canonical.contains_key(&tag) {
                return None;
            }
            canonical.insert(tag, value);
        }
        Self::intern(canonical.into_iter().collect())
    }

    fn intern(entries: Vec<Feature>) -> Option<Self> {
        if entries.is_empty() {
            return Some(Self::default());
        }
        let mut table = FEATURES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = table.ids.get(entries.as_slice()) {
            return Some(id);
        }
        let id = Self(u32::try_from(table.values.len()).ok()?.checked_add(1)?);
        use std::fmt::Write;
        let mut css = String::new();
        for (tag, value) in &entries {
            if !css.is_empty() {
                css.push_str(", ");
            }
            let tag = std::str::from_utf8(tag).expect("validated ASCII tag");
            write!(css, "\"{tag}\" {value}").ok()?;
            if css.len() > Self::MAX_INPUT_BYTES {
                return None;
            }
        }
        // Like font families, the canonical values live for the process's
        // lifetime: an ID may still be held by a copied style in any surface.
        // Permanent immutable entries and CSS let readers use them outside the lock.
        let entries: &'static [Feature] = Box::leak(entries.into_boxed_slice());
        table.values.push(InternedFeatures {
            entries,
            css: Box::leak(css.into_boxed_str()),
        });
        table.ids.insert(entries, id);
        Some(id)
    }

    /// Parses portable CSS feature settings: quoted four-byte ASCII tags
    /// (letters, digits and underscores), optionally followed by an integer in
    /// `0..=i32::MAX`, `on` or `off`. Older native HarfBuzz parsers cannot encode
    /// the other printable ASCII characters allowed in CSS tags. As with other
    /// NSH style values, CSS comments are unsupported. Both the input and
    /// canonical CSS representation must fit in 1024 bytes.
    pub fn parse(input: &str) -> Option<Self> {
        if input.len() > Self::MAX_INPUT_BYTES {
            return None;
        }
        let whitespace = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
        if input
            .trim_matches(whitespace)
            .eq_ignore_ascii_case("normal")
        {
            return Some(Self::default());
        }
        Self::new(&tagged_settings(input, |value| match value {
            "" => Some(1),
            n if n.eq_ignore_ascii_case("on") => Some(1),
            n if n.eq_ignore_ascii_case("off") => Some(0),
            n => u32::try_from(n.parse::<i32>().ok()?).ok(),
        })?)
    }

    fn entries(self) -> &'static [Feature] {
        if self.0 == 0 {
            return &[];
        }
        FEATURES.lock().unwrap_or_else(|e| e.into_inner()).values[self.0 as usize - 1].entries
    }

    /// The explicit value for a tag, if set (without applying `fontVariant`).
    #[doc(hidden)]
    pub fn get(self, tag: [u8; 4]) -> Option<u32> {
        let entries = self.entries();
        entries
            .binary_search_by_key(&tag, |&(t, _)| t)
            .ok()
            .map(|i| entries[i].1)
    }

    /// Effective OpenType tags and values, with explicit settings overriding variants.
    #[doc(hidden)]
    pub fn effective(self, variant: FontVariant) -> impl Iterator<Item = ([u8; 4], u32)> {
        let entries = self.entries();
        variant
            .tags()
            .filter_map(move |tag| {
                let tag = tag.as_bytes().try_into().expect("four-byte variant tag");
                entries
                    .binary_search_by_key(&tag, |&(t, _)| t)
                    .is_err()
                    .then_some((tag, 1))
            })
            .chain(entries.iter().copied())
    }

    /// Canonical CSS representation, including explicit zero values.
    #[doc(hidden)]
    pub fn css(self) -> &'static str {
        if self.0 == 0 {
            return "normal";
        }
        FEATURES.lock().unwrap_or_else(|e| e.into_inner()).values[self.0 as usize - 1].css
    }
}

impl std::fmt::Debug for FontFeatureSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontFeatureSettings({:?})", self.css())
    }
}

/// `fontVariant`: OpenType features, as bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontVariant(pub u8);

impl FontVariant {
    /// `small-caps`.
    pub const SMALL_CAPS: u8 = 1;
    /// `oldstyle-nums`.
    pub const OLDSTYLE_NUMS: u8 = 2;
    /// `lining-nums`.
    pub const LINING_NUMS: u8 = 4;
    /// `tabular-nums`.
    pub const TABULAR_NUMS: u8 = 8;
    /// `proportional-nums`.
    pub const PROPORTIONAL_NUMS: u8 = 16;

    /// Parses space-separated variant names.
    pub fn parse(s: &str) -> Option<Self> {
        let mut bits = 0;
        for word in s.split_whitespace() {
            bits |= match word {
                "small-caps" => Self::SMALL_CAPS,
                "oldstyle-nums" => Self::OLDSTYLE_NUMS,
                "lining-nums" => Self::LINING_NUMS,
                "tabular-nums" => Self::TABULAR_NUMS,
                "proportional-nums" => Self::PROPORTIONAL_NUMS,
                "normal" => 0,
                _ => return None,
            };
        }
        Some(Self(bits))
    }

    /// Whether `bit` is set.
    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    /// The OpenType feature tags.
    pub fn tags(self) -> impl Iterator<Item = &'static str> {
        [
            (Self::SMALL_CAPS, "smcp"),
            (Self::OLDSTYLE_NUMS, "onum"),
            (Self::LINING_NUMS, "lnum"),
            (Self::TABULAR_NUMS, "tnum"),
            (Self::PROPORTIONAL_NUMS, "pnum"),
        ]
        .into_iter()
        .filter(move |&(bit, _)| self.has(bit))
        .map(|(_, tag)| tag)
    }
}

impl ViewStyle {
    /// Property groups with independent timing. The first stays inline.
    pub fn transitions(&self) -> impl Iterator<Item = &Transition> + Clone {
        self.transition
            .iter()
            .chain(self.additional_transitions.as_deref().unwrap_or_default())
            .filter(|t| t.properties.0 != 0)
    }

    pub(crate) fn set_transition(&mut self, transition: Option<Transition>) {
        self.transition = transition;
        self.additional_transitions = None;
    }

    pub(crate) fn edit_transitions(&mut self, edit: impl Fn(&mut Transition)) {
        edit(self.transition.get_or_insert_default());
        if let Some(more) = &mut self.additional_transitions {
            for t in Arc::make_mut(more) {
                edit(t);
            }
        }
    }

    /// Drops the gradient backgrounds, so the background color shows: what
    /// press feedback and animated background colors do (a gradient is
    /// drawn over the color and would hide them).
    pub(crate) fn clear_background_images(&mut self) {
        if let Some(e) = self
            .effects
            .as_deref()
            .filter(|e| !e.background_images.is_empty())
        {
            let mut effects = e.clone();
            effects.background_images.clear();
            self.effects = crate::effects::shared(effects);
        }
    }

    /// `clipPath`: the shape everything the view draws is clipped to.
    #[inline]
    pub fn clip_path(&self) -> Option<&ClipPath> {
        self.effects.as_deref().and_then(|e| e.clip_path.as_ref())
    }

    /// The radius of each corner (before fitting them to a size with
    /// [`CornerRadii::fit`]).
    pub fn radii(&self) -> CornerRadii {
        let radii = self
            .corner_radius
            .map(|r| r.unwrap_or(self.border_radius).max(Points::ZERO));
        CornerRadii {
            continuous: self.continuous_corners,
            ..CornerRadii::circular(radii)
        }
    }
}

impl Default for ViewStyle {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl ViewStyle {
    /// [`Default::default`], as a constant.
    pub(crate) const DEFAULT: Self = Self {
        background_color: Color::TRANSPARENT,
        border_radius: Points::ZERO,
        corner_radius: Corners {
            top_left: None,
            top_right: None,
            bottom_right: None,
            bottom_left: None,
        },
        continuous_corners: false,
        borders: Borders::NONE,
        opacity: 1.0,
        overflow_hidden: false,
        transform: Transform::IDENTITY,
        tint_color: None,
        accent_color: None,
        elevation: Points::ZERO,
        transform_origin: TransformOrigin::CENTER,
        object_position: ObjectPosition::CENTER,
        image_rendering: ImageRendering::Auto,
        backface_hidden: false,
        effects: None,
        blend_mode: BlendMode::Normal,
        backdrop_material: BackdropMaterial::UltraThin,
        glass_effect: GlassEffect::None,
        glass_container_spacing: Points(0.0),
        glass_tint_color: None,
        glass_interactive: false,
        macos_backdrop: None,
        windows_backdrop: None,
        outline: Outline::NONE,
        hidden: false,
        cursor: Cursor::Auto,
        transition: None,
        additional_transitions: None,
        animation: None,
        shows_label: false,
        label_arrow_only: false,
    };
}

/// A shadow behind text (`textShadow`, `text-shadow-*`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextShadow {
    /// Color.
    pub color: Color,
    /// Horizontal offset.
    pub offset_x: Points,
    /// Vertical offset.
    pub offset_y: Points,
    /// Blur radius.
    pub radius: Points,
}

/// Text properties as written on a node; unset values are inherited from
/// the enclosing text.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextStyle {
    /// Foreground color.
    pub color: Option<Color>,
    /// Font size.
    pub font_size: Option<Points>,
    /// Font weight, `100..=900`.
    pub font_weight: Option<u16>,
    /// Line height.
    pub line_height: Option<Points>,
    /// Block alignment (only meaningful on a text block).
    pub text_align: Option<TextAlign>,
    /// Whether `text_align`'s left or right is a side (`left`, `right`),
    /// kept right to left, rather than the start or the end (`start`,
    /// `end`), which right to left is the other side.
    pub text_align_physical: bool,
    /// How far the first line of each paragraph starts from the leading
    /// edge (`textIndent`); `None` inherits. A negative value is 0: the
    /// first line does not hang into the margin.
    pub text_indent: Option<Points>,
    /// The same in ems of this node's font size (`"2em"`); overrides
    /// `text_indent` when set after it.
    pub text_indent_em: Option<f32>,
    /// Font family; `None` inherits (the system font at the root).
    pub font_family: Option<FontFamily>,
    /// Italic (`fontStyle`).
    pub italic: Option<bool>,
    /// Extra space between characters.
    pub letter_spacing: Option<Points>,
    /// Extra space between characters in ems of this node's font size
    /// (`"0.05em"`); overrides `letter_spacing` when set after it.
    pub letter_spacing_em: Option<f32>,
    /// A line-height length relative to this node's font size (`em` or
    /// a percentage), resolved before inheritance.
    pub line_height_em: Option<f32>,
    /// The font size relative to the inherited font size (`"0.875em"`,
    /// `"87.5%"`), resolved before inheritance; overrides `font_size`.
    pub font_size_em: Option<f32>,
    /// Line height as a multiple of the font size (`"1.5"`),
    /// inherited as a multiple.
    pub line_height_multiple: Option<f32>,
    /// Underline / strikethrough.
    pub decoration: Option<TextDecoration>,
    /// `textDecorationStyle`.
    pub decoration_style: Option<DecorationStyle>,
    /// `textDecorationThickness`.
    pub decoration_thickness: Option<Points>,
    /// `textUnderlineOffset`: below the baseline.
    pub underline_offset: Option<Points>,
    /// Color of the decoration lines; the text color by default.
    pub decoration_color: Option<Color>,
    /// Case transform.
    pub transform: Option<TextTransform>,
    /// The text shadow's color (`textShadow`, `text-shadow-*`: its widest
    /// layer's).
    pub shadow_color: Option<Color>,
    /// The text shadow's offset.
    pub shadow_offset: Option<Point<Points>>,
    /// The text shadow's blur radius.
    pub shadow_radius: Option<Points>,
    /// `fontVariant`.
    pub font_variant: Option<FontVariant>,
    /// Explicit OpenType feature settings; None inherits.
    pub font_feature_settings: Option<FontFeatureSettings>,
    /// `fontVariationSettings`; None inherits.
    pub font_variation_settings: Option<FontVariationSettings>,
    /// `fontSmoothing`.
    pub font_smoothing: Option<FontSmoothing>,
    /// `writingDirection`: right to left (`Some(true)`), left to right, or
    /// from the content (`None`, `auto`).
    pub writing_direction: Option<bool>,
    /// `textAlignVertical`: where text shorter than its box sits, 0% top
    /// (`auto`, `top`), 50% `center`, 100% `bottom`.
    pub align_vertical: Option<Percentage>,
    /// `placeholderColor`: an input's placeholder (not inherited).
    pub placeholder_color: Option<Color>,
    /// `selectionColor`: an input's or a selectable text's selection
    /// highlight (not inherited).
    pub selection_color: Option<Color>,
    /// `caretColor`: an input's caret (not inherited).
    pub caret_color: Option<Color>,
}

impl TextStyle {
    /// [`Default::default`], as a constant.
    pub(crate) const DEFAULT: Self = Self {
        color: None,
        font_size: None,
        font_weight: None,
        line_height: None,
        text_align: None,
        text_align_physical: false,
        text_indent: None,
        text_indent_em: None,
        font_family: None,
        italic: None,
        letter_spacing: None,
        letter_spacing_em: None,
        line_height_em: None,
        font_size_em: None,
        line_height_multiple: None,
        decoration: None,
        decoration_style: None,
        decoration_thickness: None,
        underline_offset: None,
        decoration_color: None,
        transform: None,
        shadow_color: None,
        shadow_offset: None,
        shadow_radius: None,
        font_variant: None,
        font_feature_settings: None,
        font_variation_settings: None,
        font_smoothing: None,
        writing_direction: None,
        align_vertical: None,
        placeholder_color: None,
        selection_color: None,
        caret_color: None,
    };
}

impl TextStyle {
    /// The text shadow these properties describe, if any. Like NSShadow, an
    /// offset or radius without a color uses black at a third of opacity.
    pub fn shadow(&self) -> Option<TextShadow> {
        if self.shadow_color.is_none()
            && self.shadow_offset.is_none()
            && self.shadow_radius.is_none()
        {
            return None;
        }
        let color = self.shadow_color.unwrap_or(Color(0x0000_0055));
        if color.is_transparent() {
            return None;
        }
        let offset = self.shadow_offset.unwrap_or_default();
        Some(TextShadow {
            color,
            offset_x: offset.x,
            offset_y: offset.y,
            radius: self.shadow_radius.unwrap_or_default().max(Points::ZERO),
        })
    }
}

/// What `fill` or `stroke` paints with (CSS's and SVG's `<paint>`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SvgPaint {
    /// `none`: nothing.
    None,
    /// `currentColor`: the element's text color (`color`, inherited).
    CurrentColor,
    /// A color.
    Color(Color),
}

/// SVG's paint properties, as CSS has them on any element and inherits
/// them (`fill`, `stroke`, `strokeWidth`, `strokeDasharray`; `fill-*` /
/// `stroke-*`): what the shapes a Rust component draws paint with (the
/// marks of `nsh/base/plot`), read through a drawing's
/// [`crate::canvas::ViewPaint`]s. Unset values inherit; at the root they
/// are CSS's initial values, which the drawing names.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PaintStyle {
    /// `fill`.
    pub fill: Option<SvgPaint>,
    /// `stroke`.
    pub stroke: Option<SvgPaint>,
    /// `strokeWidth`.
    pub stroke_width: Option<Points>,
    /// `strokeDasharray`: the dashes and gaps, empty for `none`.
    pub stroke_dasharray: Option<Arc<[Points]>>,
}

impl PaintStyle {
    /// These properties where set, `parent`'s (the inherited ones) where
    /// not.
    pub fn inherit(&self, parent: &PaintStyle) -> PaintStyle {
        PaintStyle {
            fill: self.fill.or(parent.fill),
            stroke: self.stroke.or(parent.stroke),
            stroke_width: self.stroke_width.or(parent.stroke_width),
            stroke_dasharray: self
                .stroke_dasharray
                .clone()
                .or_else(|| parent.stroke_dasharray.clone()),
        }
    }
}

/// A complete node style, split by consumer.
#[derive(Debug, Clone)]
pub struct Style {
    /// Layout properties, consumed by taffy.
    pub layout: taffy::Style,
    /// Visual properties of the native view.
    pub view: ViewStyle,
    /// Text properties.
    pub text: TextStyle,
    /// SVG's paint properties (inherited, as text properties are).
    pub paint: PaintStyle,
    /// Visual properties driven by native animation nodes; they override
    /// the static values while bound.
    pub animated: Vec<(crate::animation::AnimationProp, crate::animation::NodeId)>,
    /// `zIndex`: stacking order among siblings (higher on top).
    pub z_index: i32,
    /// `verticalAlign`: where the element sits in its line when it is
    /// inside a `<Text>`.
    pub vertical_align: VerticalAlign,
    /// `direction`: right to left (`Some(true)`), left to right, or
    /// inherited (`None`).
    pub direction: Option<bool>,
    /// Start / end properties, placed by the resolved direction.
    pub logical: Logical,
    /// Values that only show together with another property.
    pub(crate) pending: Pending,
    /// CSS's `perspective` (`perspective-*`, `Styled::perspective`): the
    /// depth the view gives its children's 3D transforms, seen from its
    /// center; the core composes it into their transforms.
    pub perspective: Option<Points>,
}

/// Values of properties that take effect only together with another one,
/// kept so that the result does not depend on the order they are set in:
/// `outlineWidth` under `outlineStyle: "none"` and the border widths under
/// `borderStyle: "none"` (no outline, no border, as in CSS),
/// `animationDuration` and the other `animation*` keys before
/// `animationName`.
#[derive(Clone, Default)]
pub(crate) struct Pending {
    /// `outlineWidth` as set.
    outline_width: Points,
    /// `outlineStyle: "none"` / `"hidden"`.
    outline_hidden: bool,
    /// The border widths as set: top, right, bottom, left.
    border_widths: [Points; 4],
    /// `borderStartWidth`, `borderEndWidth` as set.
    border_logical: [Option<Points>; 2],
    /// `borderStyle: "none"` / `"hidden"`: every used width is 0.
    border_hidden: bool,
    /// Physical horizontal writes that came *after* a logical `start` / `end`
    /// declaration, so [`apply_direction`] lets the later physical side win
    /// without losing the logical side in the opposite direction.
    pub(crate) logical_overrides: LogicalOverrides,
    /// `position: "fixed"`: laid out and mounted in its root view's box.
    pub(crate) fixed_position: bool,
    /// `position: "sticky"`: laid out as `relative`, its insets where it
    /// sticks in the viewport of the scroll view around it.
    pub(crate) sticky_position: bool,
    /// `animationDuration`.
    animation_duration: Option<f32>,
    /// `animationDelay`.
    animation_delay: Option<f32>,
    /// `animationTimingFunction`.
    animation_easing: Option<[f32; 4]>,
    /// `animationIterationCount` (`None` inside: forever).
    animation_iterations: Option<Option<u32>>,
    /// `animationFrameRate` (`None` inside: the screen's highest).
    animation_frame_rate: Option<Option<f32>>,
    /// The `env()` terms of the padding and margin, added by the core to
    /// the lengths their declarations set.
    pub(crate) env: EnvEdges,
    /// `objectFit`: how an image or a video fits its box (`None`: the
    /// element's default).
    pub(crate) object_fit: Option<crate::ResizeMode>,
    /// `numberOfLines`: the most lines of a text (`Some(0)`, `none`: no clamp
    /// over a class's).
    pub(crate) number_of_lines: Option<u32>,
    /// `textOverflow`: where a clamped text is cut.
    pub(crate) text_overflow: Option<EllipsizeMode>,
    /// `userSelect`: whether a text can be selected (`None`, `auto`: the
    /// view's around it, else the platform's).
    pub(crate) user_select: Option<bool>,
    /// `pointerEvents`: which touches the view and the views in it take.
    pub(crate) pointer_events: Option<crate::props::PointerEvents>,
    /// The `boxShadow` layers (by index) that name no color: CSS's
    /// `currentColor`, filled in by [`Style::apply_current_color`].
    current_shadows: u64,
    /// The `textShadow` names no color.
    current_text_shadow: bool,
    /// The color properties set to `currentColor` last ([`current_bits`]),
    /// filled in by [`Style::apply_current_color`].
    current_colors: u16,
    /// The `filter` list's `drop-shadow()`s (by index) that name no color:
    /// CSS's `currentColor`.
    current_drop_shadows: u64,
    /// Values that write `currentColor` inside them (a gradient's stop, a
    /// `color-mix()`, a shadow's color), by property: parsed again with
    /// the color by [`Style::apply_current_color`].
    current_values: Vec<(StyleKey, Box<str>)>,
    /// How many entries of the transform list each [`TransformProperty`]
    /// holds, in their order, then the steps Rust components bind after
    /// them ([`StyleDecl::Transform`]).
    transform_counts: [u8; TRANSFORM_PARTS],
}

/// [`TransformProperty`]'s parts of a transform list, and the bound steps
/// after them.
const TRANSFORM_PARTS: usize = 5;

/// The properties a view's transform is made of, in the order CSS
/// composes them: `translate`, `rotate`, `scale`, then `transform` (CSS's
/// string, or a list of steps whose amounts may be animated values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransformProperty {
    /// `translate`.
    Translate,
    /// `rotate`.
    Rotate,
    /// `scale`.
    Scale,
    /// `transform`.
    Transform,
}

/// Bookkeeping, not what the style shows: styles that look the same print
/// the same (tests compare typed styles and classes so).
impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pending")
    }
}

impl Pending {
    /// `animation` with the `animation*` values set.
    fn animation(&self, mut animation: KeyframeAnimation) -> KeyframeAnimation {
        if let Some(ms) = self.animation_duration {
            animation.duration = ms;
        }
        if let Some(ms) = self.animation_delay {
            animation.delay = ms;
        }
        if let Some(easing) = self.animation_easing {
            animation.easing = easing;
        }
        if let Some(count) = self.animation_iterations {
            animation.iterations = count;
        }
        if let Some(hz) = self.animation_frame_rate {
            animation.frame_rate = hz;
        }
        animation
    }
}

/// A CSS environment variable (`env()`) a padding or margin may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvVar {
    /// `safe-area-inset-top`: the top inset of the root view the node
    /// renders in.
    SafeAreaInsetTop,
    /// `safe-area-inset-right`.
    SafeAreaInsetRight,
    /// `safe-area-inset-bottom`.
    SafeAreaInsetBottom,
    /// `safe-area-inset-left`.
    SafeAreaInsetLeft,
    /// `keyboard-inset-height` (the VirtualKeyboard API's): the software
    /// keyboard's height over the surface, 0 while it is hidden.
    KeyboardInsetHeight,
}

impl EnvVar {
    /// The variable named `name`, if NSH has it.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "safe-area-inset-top" => Self::SafeAreaInsetTop,
            "safe-area-inset-right" => Self::SafeAreaInsetRight,
            "safe-area-inset-bottom" => Self::SafeAreaInsetBottom,
            "safe-area-inset-left" => Self::SafeAreaInsetLeft,
            "keyboard-inset-height" => Self::KeyboardInsetHeight,
            _ => return None,
        })
    }
}

/// The `env()` terms of a node's padding and margin by physical edge (top,
/// right, bottom, left).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EnvEdges {
    /// The padding's.
    pub(crate) padding: [Option<EnvVar>; 4],
    /// The margin's.
    pub(crate) margin: [Option<EnvVar>; 4],
}

impl EnvEdges {
    /// Whether no edge has a term.
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A padding or margin value using `env()`: `env(name)`, `env(name,
/// <length>)`, `calc(env(name) + <length>)` or `calc(<length> +
/// env(name))`. `None` when `s` uses no `env()`; else the length part (in
/// points) and the variable (none when an unknown name's fallback stands
/// in for it), or an error for anything else.
pub(crate) fn env_length(s: &str) -> Option<Result<(f32, Option<EnvVar>), StyleError>> {
    if !s.contains("env(") {
        return None;
    }
    // One term: `env(...)` or a length.
    fn term(s: &str) -> Option<(f32, Option<EnvVar>)> {
        let Some(args) = s.strip_prefix("env(").and_then(|r| r.strip_suffix(')')) else {
            return Some((css::length(s)?, None));
        };
        let (name, fallback) = match args.split_once(',') {
            Some((name, fallback)) => (name.trim(), Some(fallback.trim())),
            None => (args.trim(), None),
        };
        match EnvVar::parse(name) {
            Some(var) => Some((0.0, Some(var))),
            // CSS: an unknown variable is its fallback.
            None => Some((css::length(fallback?)?, None)),
        }
    }
    let parse = |s: &str| {
        let s = s.trim();
        let Some(inner) = s.strip_prefix("calc(").and_then(|r| r.strip_suffix(')')) else {
            return term(s);
        };
        // `a + b`, the `+` outside parentheses and between white space, as
        // CSS requires.
        let mut depth = 0i32;
        let mut plus = None;
        for (i, c) in inner.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                '+' if depth == 0 => {
                    let spaced = inner[..i].ends_with(char::is_whitespace)
                        && inner[i + 1..].starts_with(char::is_whitespace);
                    if !spaced || plus.is_some() {
                        return None;
                    }
                    plus = Some(i);
                }
                _ => {}
            }
        }
        let at = plus?;
        let (a, b) = (term(inner[..at].trim())?, term(inner[at + 1..].trim())?);
        if a.1.is_some() && b.1.is_some() {
            return None;
        }
        Some((a.0 + b.0, a.1.or(b.1)))
    };
    Some(parse(s).ok_or(StyleError::InvalidValue))
}

/// The physical edges (top, right, bottom, left) a margin or padding key
/// sets.
fn edges(key: StyleKey) -> &'static [usize] {
    use StyleKey as K;
    match key {
        K::Margin | K::Padding => &[0, 1, 2, 3],
        K::MarginHorizontal | K::PaddingHorizontal => &[1, 3],
        K::MarginVertical | K::PaddingVertical => &[0, 2],
        K::MarginTop | K::PaddingTop => &[0],
        K::MarginRight | K::PaddingRight => &[1],
        K::MarginBottom | K::PaddingBottom => &[2],
        _ => &[3],
    }
}

/// The length part of an `env()` value, in points ([`env_length`]).
fn env_points(v: StyleValue<'_>) -> Points {
    match v {
        StyleValue::Str(s) => px(env_length(s).and_then(Result::ok).map_or(0.0, |(l, _)| l)),
        _ => Points::ZERO,
    }
}

/// A padding edge: its length and its `env()` term.
fn padding_edge(v: StyleValue<'_>) -> Result<(LengthPercentage, Option<EnvVar>), StyleError> {
    if let StyleValue::Str(s) = v
        && let Some(env) = env_length(s)
    {
        let (length, var) = env?;
        // Padding is never negative.
        if length < 0.0 {
            return Err(StyleError::InvalidValue);
        }
        return Ok((LengthPercentage::length(length), var));
    }
    Ok((lp_or_zero(v)?, None))
}

/// A margin edge: its length and its `env()` term.
fn margin_edge(v: StyleValue<'_>) -> Result<(LengthPercentageAuto, Option<EnvVar>), StyleError> {
    if let StyleValue::Str(s) = v
        && let Some(env) = env_length(s)
    {
        let (length, var) = env?;
        return Ok((LengthPercentageAuto::length(length), var));
    }
    Ok((lpa_or_zero(v)?, None))
}

/// Properties named by start and end (`marginStart`, `borderTopEndRadius`
/// ...): left and right in left-to-right layouts, the other way around in
/// right-to-left ones.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Logical {
    /// `marginStart`, `marginEnd`.
    pub margin: [Option<LengthPercentageAuto>; 2],
    /// `paddingStart`, `paddingEnd`.
    pub padding: [Option<LengthPercentage>; 2],
    /// `start`, `end`.
    pub inset: [Option<LengthPercentageAuto>; 2],
    /// `borderStartWidth`, `borderEndWidth`.
    pub border_width: [Option<Points>; 2],
    /// `borderStartColor`, `borderEndColor`.
    pub border_color: [Option<Color>; 2],
    /// `borderTopStartRadius`, `borderTopEndRadius`,
    /// `borderBottomEndRadius`, `borderBottomStartRadius`.
    pub radius: [Option<Points>; 4],
}

impl Logical {
    /// Whether no start / end property is set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn set_side<T>(rect: &mut taffy::Rect<T>, left: bool, value: T) {
    if left {
        rect.left = value;
    } else {
        rect.right = value;
    }
}

/// Gives an unset `alignContent` (taffy's `normal`) its meaning for the
/// node's display: React Native's `flex-start` for flex (and block)
/// containers, where taffy's `normal` would stretch wrapped lines, and
/// CSS's `normal` for grids, whose auto tracks then stretch to fill the
/// container. (`justifyContent`'s `normal` is already `flex-start` in
/// flex containers.)
pub(crate) fn resolve_normal_alignment(layout: &mut taffy::Style) {
    if layout.display != Display::Grid && layout.align_content == AlignContent::NORMAL {
        layout.align_content = AlignContent::FLEX_START;
    }
}

/// The layout style of a view that nothing styles: React Native's defaults
/// ([`Style::default`]'s) with `alignContent` resolved.
pub(crate) fn unstyled_layout() -> taffy::Style {
    let mut layout = Style::default().layout;
    resolve_normal_alignment(&mut layout);
    layout
}

/// Tracks which physical horizontal sides (`LEFT`, `RIGHT`) were written
/// after each logical slot (`[start, end]`), using 2 bits per slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct LogicalPairOverride(u8);

impl LogicalPairOverride {
    const LEFT: u8 = 1;
    const RIGHT: u8 = 2;

    fn clear_slot(&mut self, slot: usize) {
        self.0 &= !(0b11 << (slot * 2));
    }

    fn override_side(&mut self, left: bool) {
        let bit = if left { Self::LEFT } else { Self::RIGHT };
        self.0 |= bit | (bit << 2);
    }

    fn override_both(&mut self) {
        self.0 = 0b1111;
    }

    fn is_overridden(self, slot: usize, left: bool) -> bool {
        let bit = if left { Self::LEFT } else { Self::RIGHT };
        self.0 & (bit << (slot * 2)) != 0
    }
}

/// Physical-over-logical side overrides recorded while declarations apply,
/// consumed by [`apply_direction`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LogicalOverrides {
    margin: LogicalPairOverride,
    padding: LogicalPairOverride,
    inset: LogicalPairOverride,
    border_width: LogicalPairOverride,
    border_color: LogicalPairOverride,
    radius_top: LogicalPairOverride,
    radius_bottom: LogicalPairOverride,
}

/// Lays a node out in direction `rtl`: its left and right properties keep
/// their sides, as in CSS, and its start / end ones take the sides the
/// direction gives them unless a later physical declaration wrote that side.
pub(crate) fn apply_direction(
    layout: &mut taffy::Style,
    view: &mut ViewStyle,
    logical: &Logical,
    overrides: &LogicalOverrides,
    mut env: Option<&mut EnvEdges>,
    rtl: bool,
) {
    layout.direction = if rtl {
        taffy::Direction::Rtl
    } else {
        taffy::Direction::Ltr
    };
    if logical.is_empty() {
        return;
    }
    // Start is the left side left to right.
    for (i, left) in [!rtl, rtl].into_iter().enumerate() {
        let side = if left { 3 } else { 1 };
        if !overrides.margin.is_overridden(i, left)
            && let Some(v) = logical.margin[i]
        {
            set_side(&mut layout.margin, left, v);
            if let Some(env) = env.as_deref_mut() {
                env.margin[side] = None;
            }
        }
        if !overrides.padding.is_overridden(i, left)
            && let Some(v) = logical.padding[i]
        {
            set_side(&mut layout.padding, left, v);
            if let Some(env) = env.as_deref_mut() {
                env.padding[side] = None;
            }
        }
        if !overrides.inset.is_overridden(i, left)
            && let Some(v) = logical.inset[i]
        {
            set_side(&mut layout.inset, left, v);
        }
        if !overrides.border_width.is_overridden(i, left)
            && let Some(w) = logical.border_width[i]
        {
            set_side(&mut layout.border, left, LengthPercentage::length(w.0));
            *view.borders.width_mut(side) = w;
        }
        if !overrides.border_color.is_overridden(i, left)
            && let Some(c) = logical.border_color[i]
        {
            view.borders.colors[side] = c;
        }
    }
    // Corners: top start, top end, bottom end, bottom start.
    let c = &mut view.corner_radius;
    for (i, left) in [!rtl, rtl].into_iter().enumerate() {
        if !overrides.radius_top.is_overridden(i, left)
            && let Some(r) = logical.radius[i]
        {
            if left {
                c.top_left = Some(r);
            } else {
                c.top_right = Some(r);
            }
        }
        // Bottom slot 0 is bottom_start (`radius[3]`), slot 1 is bottom_end (`radius[2]`).
        let bottom = if i == 0 {
            logical.radius[3]
        } else {
            logical.radius[2]
        };
        if !overrides.radius_bottom.is_overridden(i, left)
            && let Some(r) = bottom
        {
            if left {
                c.bottom_left = Some(r);
            } else {
                c.bottom_right = Some(r);
            }
        }
    }
}

impl Default for Style {
    /// React Native defaults, which differ from CSS (and taffy) defaults.
    fn default() -> Self {
        let layout = taffy::Style {
            display: Display::Flex,
            position: Position::Relative,
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            // Unset: `flex-start` (React Native) outside grids, CSS's
            // `normal` in grids (`resolve_normal_alignment`).
            align_content: AlignContent::NORMAL,
            // Unset: 0, as in Yoga (`min_len`).
            min_size: taffy::Size {
                width: LengthPercentageAuto::length(0.0),
                height: LengthPercentageAuto::length(0.0),
            },
            ..taffy::Style::DEFAULT
        };
        Self {
            layout,
            view: ViewStyle::default(),
            text: TextStyle::default(),
            paint: PaintStyle::default(),
            animated: Vec::new(),
            z_index: 0,
            vertical_align: VerticalAlign::Baseline,
            direction: None,
            logical: Logical::default(),
            pending: Pending::default(),
            perspective: None,
        }
    }
}

/// Which TypeScript style interface a property belongs to (each extends
/// the one before: layout, then views, then text or images).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StyleGroup {
    Layout,
    View,
    Text,
    Image,
    Input,
}

/// A style property's TypeScript declaration (`js::style`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct StyleType {
    pub(crate) name: &'static str,
    pub(crate) group: StyleGroup,
    pub(crate) ts: &'static str,
    pub(crate) doc: Option<&'static str>,
}

/// The style properties the JS bridge decodes itself (objects and lists,
/// `crates/nsh-js/src/protocol.rs`), for the TypeScript declarations.
pub(crate) const OBJECT_STYLE_TYPES: &[StyleType] = &[];

macro_rules! style_keys {
    ($($key:ident = $name:literal: $group:ident $ts:literal $($doc:literal)?),* $(,)?) => {
        /// The style properties' TypeScript declarations, in order.
        pub(crate) const STYLE_TYPES: &[StyleType] = if crate::element::DECLARATIONS {
            &[$(StyleType {
                name: $name,
                group: StyleGroup::$group,
                ts: $ts,
                doc: style_keys!(@doc $($doc)?),
            }),*]
        } else {
            &[]
        };

        /// A style property, by its React Native name.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum StyleKey {
            $(
                #[doc = concat!("`", $name, "`")]
                $key,
            )*
        }

        impl StyleKey {
            /// The key named `name` (React Native's camel case).
            pub fn parse(name: &str) -> Option<StyleKey> {
                Some(match name {
                    $($name => StyleKey::$key,)*
                    _ => return None,
                })
            }

            /// The React Native name.
            pub fn name(self) -> &'static str {
                match self {
                    $(StyleKey::$key => $name,)*
                }
            }
        }
    };
    (@doc) => { None };
    (@doc $doc:literal) => { Some($doc) };
}

style_keys! {
    Display = "display": Layout "\"flex\" | \"grid\" | \"block\" | \"flow-root\" | \"none\"" "`flex` lays the children out in a row unless `flexDirection` (or a class) sets a direction, as in CSS; a view that sets no display lays them out in a column.",
    BoxSizing = "boxSizing": Layout "\"border-box\" | \"content-box\"" "The box that width and height include.",
    Position = "position": Layout "\"relative\" | \"absolute\" | \"static\" | \"fixed\" | \"sticky\"" "`static` stays in flow and lets absolute descendants use the nearest positioned ancestor as their containing block. `fixed` lays an element out in its root view and mounts it above that root view's children. `sticky`: in the flow, and while its parent shows it stays `top` (in a horizontal scroll view `left`) from the start of the viewport of the scroll view around it, as far as the end of its parent's content box, or with `bottom` (`right`) at the viewport's end less the inset while its normal place is past it; it draws above its siblings of the same `zIndex`.",
    FlexDirection = "flexDirection": Layout "\"row\" | \"column\" | \"row-reverse\" | \"column-reverse\"",
    FlexWrap = "flexWrap": Layout "\"wrap\" | \"nowrap\" | \"wrap-reverse\"",
    Flex = "flex": Layout "number | \"none\" | \"auto\" | \"initial\" | (string & {})" "CSS's shorthand: `1` is `1 1 0`, `\"none\"` is `0 0 auto`, `\"auto\"` is `1 1 auto`, or grow, shrink and basis written out (`\"2 0 50%\"`).",
    FlexGrow = "flexGrow": Layout "number",
    FlexShrink = "flexShrink": Layout "number",
    FlexBasis = "flexBasis": Layout "DimensionValue | \"min-content\" | \"max-content\" | \"fit-content\"",
    JustifyContent = "justifyContent": Layout "Exclude<Distribute, \"stretch\"> | \"stretch\"",
    AlignItems = "alignItems": Layout "ItemAlign",
    AlignSelf = "alignSelf": Layout "ItemAlign | \"auto\"",
    AlignContent = "alignContent": Layout "Distribute",
    Width = "width": Layout "DimensionValue | \"min-content\" | \"max-content\" | \"fit-content\"",
    Height = "height": Layout "DimensionValue | \"min-content\" | \"max-content\" | \"fit-content\"",
    MinWidth = "minWidth": Layout "LengthValue",
    MinHeight = "minHeight": Layout "LengthValue",
    MaxWidth = "maxWidth": Layout "LengthValue",
    MaxHeight = "maxHeight": Layout "LengthValue",
    AspectRatio = "aspectRatio": Layout "number | \"auto\" | `${number}/${number}` | `${number} / ${number}`" "Width over height: a number (`1.5`) or CSS's ratio (`\"16 / 9\"`); `\"auto\"` is none.",
    Top = "top": Layout "DimensionValue | AnimatedNode" "An animated value only for a `position: \"sticky\"` view: how far from the top of the scroll view's viewport it sticks, following the value (below a header that moves).",
    Right = "right": Layout "DimensionValue",
    Bottom = "bottom": Layout "DimensionValue",
    Left = "left": Layout "DimensionValue | AnimatedNode" "An animated value only for a `position: \"sticky\"` view in a horizontal scroll view, as `top`.",
    Margin = "margin": Layout "DimensionValue | EnvValue",
    MarginHorizontal = "marginHorizontal": Layout "DimensionValue | EnvValue",
    MarginVertical = "marginVertical": Layout "DimensionValue | EnvValue",
    MarginTop = "marginTop": Layout "DimensionValue | EnvValue",
    MarginRight = "marginRight": Layout "DimensionValue | EnvValue",
    MarginBottom = "marginBottom": Layout "DimensionValue | EnvValue",
    MarginLeft = "marginLeft": Layout "DimensionValue | EnvValue",
    Padding = "padding": Layout "LengthValue | EnvValue",
    PaddingHorizontal = "paddingHorizontal": Layout "LengthValue | EnvValue",
    PaddingVertical = "paddingVertical": Layout "LengthValue | EnvValue",
    PaddingTop = "paddingTop": Layout "LengthValue | EnvValue",
    PaddingRight = "paddingRight": Layout "LengthValue | EnvValue",
    PaddingBottom = "paddingBottom": Layout "LengthValue | EnvValue",
    PaddingLeft = "paddingLeft": Layout "LengthValue | EnvValue",
    Gap = "gap": Layout "LengthValue",
    RowGap = "rowGap": Layout "LengthValue",
    ColumnGap = "columnGap": Layout "LengthValue",
    BorderWidth = "borderWidth": View "number",
    BorderTopWidth = "borderTopWidth": View "number",
    BorderRightWidth = "borderRightWidth": View "number",
    BorderBottomWidth = "borderBottomWidth": View "number",
    BorderLeftWidth = "borderLeftWidth": View "number",
    ZIndex = "zIndex": Layout "number" "Order among siblings (stable); also the native stacking order.",
    BoxShadow = "boxShadow": View "string | BoxShadowLayer[]" "CSS `box-shadow`: offsets, blur, spread and color, several separated by commas, `inset` for inner shadows; or its layers (`[{ x: 0, y: 6, blur: 18, color: \"#0000004d\" }]`), which take numbers, not strings. A layer without a color is the text color (CSS's `currentColor`).",
    BackgroundImage = "backgroundImage": View "string" "CSS gradients drawn over the background color: `linear-gradient(...)`, `radial-gradient(...)`, `conic-gradient(...)`, several separated by commas.",
    BackgroundClip = "backgroundClip": View "\"border-box\" | \"text\"" "Where `backgroundImage` and `backgroundColor` are drawn: `\"border-box\"` (the default) fills the view, `\"text\"` fills only the glyphs of its text, so with `color: \"transparent\"` a gradient becomes the text's color.",
    Filter = "filter": View "string" "CSS filters of the view and its content: `brightness()`, `contrast()`, `grayscale()`, `hue-rotate()`, `invert()`, `saturate()`, `sepia()`, `opacity()`, `blur()`, `drop-shadow()`. With `transitionProperty: \"filter\"` (or `all`), the native transition engine animates a lone `blur()` radius, including to or from `none`, and applies other filter lists at once; Web forwards CSS `transition-property: filter` to the browser.",
    BackdropFilter = "backdropFilter": View "string" "CSS filters of what is behind the view (`blur(10px)`).",
    MaskImage = "maskImage": View "string" "A CSS gradient whose alpha decides how much of the view is drawn, fully where opaque and not at all where transparent: `linear-gradient(...)`, `radial-gradient(...)`, `conic-gradient(...)`. Masks everything the view draws, its backdrop filter included, whose blur then draws without the system material's tint. It transitions (`transitionProperty: \"mask-image\"`, or `all`) between gradients of the same kind and number of stops, each stop's color and position on its own, so a fade can grow in from an edge; any other change, and to or from `none`, applies at once, as in CSS. Not drawn on GPUI.",
    ClipPath = "clipPath": View "string" "CSS's `clip-path`: everything the view draws, the views in it included, shows only inside the shape, and only there does a press reach the view or the views in it. `\"inset(8px 0 0 50% round 12px)\"` moves each edge in (one to four values, as `margin`) and rounds the corners (`round`, one to four radii in points). `\"polygon(0 0, calc(100% - 16px) 0, 100% 16px, 100% 100%, 0 100%)\"` joins points, each a horizontal and a vertical value, after an optional `nonzero,` or `evenodd,` fill rule. A value is a length, a percentage of the width or height, or a `calc()` of the two. `\"none\"` clips nothing. It transitions (`transitionProperty: \"clip-path\"`, or `all`) between two `inset()`s, or between two polygons with the same fill rule and number of points; any other change applies at once, as in CSS.",
    GlassEffect = "glassEffect": View "\"none\" | \"regular\" | \"clear\" | \"regular interactive\" | \"clear interactive\"" "A glass material behind the view's content (Apple's Liquid Glass). Drawn on iOS 26 and macOS 26 and later, and as a matching glass material on Android 13 and later; elsewhere the view's `backdropFilter` is drawn as before, so give a glass view a blur to fall back to. `interactive` after the material lets the glass react to presses on iOS 26, macOS 27 and Android 13 and later (it swells and highlights under the finger or pointer, and clips its content to the glass shape regardless of `overflow`); elsewhere it is the plain material.",
    GlassContainerSpacing = "glassContainerSpacing": View "number" "Positive distance in points at which descendant glass merges on iOS 26+. Zero disables grouping. Takes precedence over glassEffect.",
    GlassTintColor = "glassTintColor": View "ColorValue" "A tint of the glass material (`glassEffect`; iOS 26, macOS 26 and Android 13 and later): the color the glass takes on, or `null` for the system default. A transparent color is an explicit tint, not a reset. Has no effect without glass; the blur fallback on earlier systems stays unchanged.",
    MixBlendMode = "mixBlendMode": View "\"normal\" | \"multiply\" | \"screen\" | \"overlay\" | \"darken\" | \"lighten\" | \"color-dodge\" | \"color-burn\" | \"hard-light\" | \"soft-light\" | \"difference\" | \"exclusion\" | \"hue\" | \"saturation\" | \"color\" | \"luminosity\" | \"plus-darker\" | \"plus-lighter\"" "How the view blends with what is behind it.",
    OutlineWidth = "outlineWidth": View "number" "A line outside the border that takes no space.",
    OutlineColor = "outlineColor": View "ColorValue",
    OutlineStyle = "outlineStyle": View "\"solid\" | \"dashed\" | \"dotted\" | \"none\" | \"hidden\"",
    OutlineOffset = "outlineOffset": View "number" "Distance from the border edge (negative: inside).",
    Visibility = "visibility": View "\"visible\" | \"hidden\" | \"collapse\"" "Hidden views keep their space. On a nested text (a span), its characters keep their place, are not drawn, and are left out of copies and screen readers.",
    Cursor = "cursor": View "\"auto\" | \"default\" | \"context-menu\" | \"alias\" | \"copy\" | \"cell\" | \"pointer\" | \"text\" | \"vertical-text\" | \"wait\" | \"progress\" | \"help\" | \"crosshair\" | \"move\" | \"all-scroll\" | \"grab\" | \"grabbing\" | \"not-allowed\" | \"no-drop\" | \"zoom-in\" | \"zoom-out\" | \"col-resize\" | \"e-resize\" | \"w-resize\" | \"ew-resize\" | \"row-resize\" | \"n-resize\" | \"s-resize\" | \"ns-resize\" | \"ne-resize\" | \"nw-resize\" | \"se-resize\" | \"sw-resize\" | \"nesw-resize\" | \"nwse-resize\" | \"none\"" "The pointer over the view (pointers and desktops).",
    Transition = "transition": View "string" "Comma-separated CSS transitions by property group, e.g. `opacity 150ms ease-out, transform 250ms cubic-bezier(0.22, 1, 0.36, 1) 20ms`. Last matching group wins.",
    TransitionProperty = "transitionProperty": View "string" "The properties that animate when they change (`\"opacity, transform\"`, `\"all\"`, `\"colors\"`, `\"filter\"`, `\"clip-path\"`, `\"mask-image\"`).",
    TransitionDuration = "transitionDuration": View "number | `${number}ms` | `${number}s`" "Milliseconds as a number, or `\"150ms\"` / `\"0.2s\"`.",
    TransitionDelay = "transitionDelay": View "number | `${number}ms` | `${number}s`",
    TransitionTimingFunction = "transitionTimingFunction": View "\"linear\" | \"ease\" | \"ease-in\" | \"ease-out\" | \"ease-in-out\" | `cubic-bezier(${string})` | `spring(${string})`" "CSS's keywords and `cubic-bezier(x1, y1, x2, y2)` (a `y` outside 0..1 overshoots), or NSH's `spring(stiffness, damping)` / `spring(stiffness, damping, mass)`: a spring's physics (a mass of 1 by default) that times itself, lasting until it settles, so `transitionDuration` is not used.",
    AnimationName = "animationName": View "\"none\" | \"spin\" | \"ping\" | \"pulse\" | \"bounce\"" "A built-in keyframe animation, run natively.",
    AnimationDuration = "animationDuration": View "number | `${number}ms` | `${number}s`",
    AnimationDelay = "animationDelay": View "number | `${number}ms` | `${number}s`",
    AnimationTimingFunction = "animationTimingFunction": View "\"linear\" | \"ease\" | \"ease-in\" | \"ease-out\" | \"ease-in-out\" | `cubic-bezier(${string})`",
    AnimationIterationCount = "animationIterationCount": View "number | \"infinite\"",
    AnimationFrameRate = "animationFrameRate": View "number" "The highest frame rate the keyframe animation needs, in Hz (a slow spinner: 30); unset, the screen's highest. Platforms that can lower their frame rate honor it.",
    TextDecorationStyle = "textDecorationStyle": Text "\"solid\" | \"double\" | \"dotted\" | \"dashed\" | \"wavy\"",
    TextDecorationThickness = "textDecorationThickness": Text "number | \"auto\" | \"from-font\"",
    TextUnderlineOffset = "textUnderlineOffset": Text "number | \"auto\"",
    FontSmoothing = "fontSmoothing": Text "\"auto\" | \"antialiased\"" "How glyph edges are smoothed (CSS's `-webkit-font-smoothing`, classes `antialiased` / `subpixel-antialiased`). The default is `\"auto\"`, which uses the platform's own text rendering. `\"antialiased\"` uses grayscale antialiasing with lighter strokes on macOS.",
    GridTemplateColumns = "gridTemplateColumns": Layout "string" "CSS grid tracks: `\"repeat(3, 1fr)\"`, `\"200px 1fr\"`, `minmax()`, `auto-fill` / `auto-fit`, line names (`\"[full-start] 1fr [content-start] 2fr [content-end full-end]\"`).",
    GridTemplateRows = "gridTemplateRows": Layout "string",
    GridAutoColumns = "gridAutoColumns": Layout "string" "Tracks of implicitly created columns.",
    GridAutoRows = "gridAutoRows": Layout "string",
    GridAutoFlow = "gridAutoFlow": Layout "\"row\" | \"column\" | \"dense\" | \"row dense\" | \"column dense\"",
    GridColumn = "gridColumn": Layout "number | string" "`\"1 / 3\"`, `\"span 2\"`, a line number or name (`\"content-start / full-end\"`, `\"span col\"`).",
    GridColumnStart = "gridColumnStart": Layout "number | string",
    GridColumnEnd = "gridColumnEnd": Layout "number | string",
    GridRow = "gridRow": Layout "number | string",
    GridRowStart = "gridRowStart": Layout "number | string",
    GridRowEnd = "gridRowEnd": Layout "number | string",
    JustifyItems = "justifyItems": Layout "ItemAlign" "How grid items sit in their areas along the row.",
    JustifySelf = "justifySelf": Layout "ItemAlign | \"auto\"",
    Direction = "direction": Layout "\"inherit\" | \"ltr\" | \"rtl\"" "Layout direction; inherited by default. As in CSS, `left` and `right` properties keep their sides right to left, while the `inlineStart` / `inlineEnd` ones (`marginStart`, `end`, ...) take the sides the direction gives them.",
    MarginStart = "marginStart": Layout "DimensionValue",
    MarginEnd = "marginEnd": Layout "DimensionValue",
    PaddingStart = "paddingStart": Layout "LengthValue",
    PaddingEnd = "paddingEnd": Layout "LengthValue",
    Start = "start": Layout "DimensionValue" "Left in left-to-right layouts, right in right-to-left ones.",
    End = "end": Layout "DimensionValue",
    BorderStartWidth = "borderStartWidth": View "number",
    BorderEndWidth = "borderEndWidth": View "number",
    BorderStartColor = "borderStartColor": View "ColorValue",
    BorderEndColor = "borderEndColor": View "ColorValue",
    BorderTopStartRadius = "borderTopStartRadius": View "number",
    BorderTopEndRadius = "borderTopEndRadius": View "number",
    BorderBottomEndRadius = "borderBottomEndRadius": View "number",
    BorderBottomStartRadius = "borderBottomStartRadius": View "number",
    BackgroundColor = "backgroundColor": View "ColorValue | AnimatedNode",
    BorderRadius = "borderRadius": View "number",
    BorderTopLeftRadius = "borderTopLeftRadius": View "number",
    BorderTopRightRadius = "borderTopRightRadius": View "number",
    BorderBottomRightRadius = "borderBottomRightRadius": View "number",
    BorderBottomLeftRadius = "borderBottomLeftRadius": View "number",
    BorderColor = "borderColor": View "ColorValue | AnimatedNode",
    BorderTopColor = "borderTopColor": View "ColorValue",
    BorderRightColor = "borderRightColor": View "ColorValue",
    BorderBottomColor = "borderBottomColor": View "ColorValue",
    BorderLeftColor = "borderLeftColor": View "ColorValue",
    BorderStyle = "borderStyle": View "\"solid\" | \"dashed\" | \"dotted\" | \"none\" | \"hidden\"" "`none` and `hidden`: no border whatever the widths (they take no space).",
    BorderCurve = "borderCurve": View "\"circular\" | \"continuous\"" "`continuous`: corners whose curvature eases into the edges (iOS app icons).",
    TintColor = "tintColor": Image "ColorValue" "Recolors a template image.",
    AccentColor = "accentColor": View "ColorValue" "CSS's `accent-color`: the color a system control shows its state in (`accent-*`), which a native component gets as its `accentColor` prop, such as a system switch's track when on; the control's own color when unset. Set on the control itself (not inherited).",
    ObjectFit = "objectFit": View "\"fill\" | \"contain\" | \"cover\" | \"none\" | \"scale-down\"" "CSS's `object-fit`: how an image or a video fits its box. Images cover it by default, videos are contained in it.",
    ObjectPosition = "objectPosition": Image "string" "Where the image sits in its box once `objectFit` has sized it, as CSS's `object-position`: keywords, percentages and lengths (`\"top\"`, `\"left bottom\"`, `\"25% 75%\"`, `\"right 10px bottom 20%\"`). A covering image is cropped around it. Default the center.",
    ImageRendering = "imageRendering": Image "\"auto\" | \"pixelated\"" "CSS's `image-rendering`: `\"pixelated\"` scales an image's pixels as sharp squares (nearest neighbor), for pixel art and sprite sheets; `\"auto\"` (the default) smooths them.",
    BackfaceVisibility = "backfaceVisibility": View "\"visible\" | \"hidden\"" "`\"hidden\"`: invisible while turned away (3D rotations).",
    Translate = "translate": View "string | number | AnimatedNode | [x: number | string | AnimatedNode, y?: number | string | AnimatedNode]" "CSS's `translate`: x, then y (`\"10px 20px\"`; percentages of the view's size, `\"-50% 0\"`); a number is points. An animated value moves it natively, along x (along both, each its own, in the `[x, y]` form).",
    Rotate = "rotate": View "string | number | AnimatedNode" "CSS's `rotate`: `\"45deg\"`, or about an axis, `\"x 90deg\"`; a number, and an animated value, is degrees about z.",
    Scale = "scale": View "string | number | AnimatedNode | [x: number | AnimatedNode, y: number | AnimatedNode]" "CSS's `scale`: `1.5`, `\"150%\"`, x and y (`\"1 2\"`, `[x, y]`).",
    Transform = "transform": View "string | TransformStep[]" "CSS's `transform`: `\"translateX(10px) rotate(45deg) scale(1.5)\"` (`translate()`, `scale()`, `rotate()` on any axis, `skew()` and `perspective()` functions), or `\"none\"`; or a list of steps whose amounts may be animated values (`[{ perspective: 800 }, { rotateY: angle }]`, a motion's `transform`). Applies after `translate`, `rotate` and `scale`, as in CSS.",
    TransformOrigin = "transformOrigin": View "string | (number | string)[]" "The point `transform` acts around: keywords, percentages and lengths (\"top left\", \"50% 0\", `[10, 20]`). Default the center.",
    Opacity = "opacity": View "number | AnimatedNode",
    Overflow = "overflow": View "\"visible\" | \"hidden\"",
    Color = "color": Text "ColorValue | AnimatedNode",
    FontSize = "fontSize": Text "number | `${number}em` | `${number}%`" "Points, or relative to the inherited font size as CSS's `em` and percentages (`\"0.875em\"`, `\"87.5%\"`), so a span scales with its paragraph.",
    FontWeight = "fontWeight": Text "\"normal\" | \"bold\" | number | `${number}`" "`\"normal\"` (400), `\"bold\"` (700) or 100–900.",
    LineHeight = "lineHeight": Text "number",
    FontFamily = "fontFamily": Text "string" "A system family or the name an imported font (`import Inter from \"./Inter.ttf\"`) evaluates to, or a list of them as CSS writes it, most preferred first (`\"Brand, 'Noto Sans SC', sans-serif\"`): characters the first lacks come from the next that has them.",
    FontStyle = "fontStyle": Text "\"normal\" | \"italic\"",
    LetterSpacing = "letterSpacing": Text "number",
    TextDecorationLine = "textDecorationLine": Text "\"none\" | \"underline\" | \"line-through\" | \"underline line-through\"",
    TextDecorationColor = "textDecorationColor": Text "ColorValue",
    WritingDirection = "writingDirection": Text "\"auto\" | \"ltr\" | \"rtl\"" "Base direction of the text; `auto` takes it from the content.",
    TextAlignVertical = "textAlignVertical": Text "\"auto\" | \"top\" | \"center\" | \"bottom\"" "Where text shorter than its box sits (`<Text>` with a height).",
    FontFeatureSettings = "fontFeatureSettings": Text "string" "CSS OpenType feature settings, or normal to reset.",
    FontVariationSettings = "fontVariationSettings": Text "string" "The values of a variable font's axes, as CSS writes them (`\"'GRAD' 150, 'wdth' 75\"`), or `normal` to reset.",
    FontVariant = "fontVariant": Text "FontVariantName[] | (string & {})" "OpenType number and letter forms: a list (`[\"tabular-nums\"]`), or CSS's names separated by spaces (`\"tabular-nums small-caps\"`).",
    TextShadow = "textShadow": Text "string | TextShadowLayer[]" "CSS's `text-shadow`: offsets, blur and color (`\"0 1px 2px rgb(0 0 0 / 0.3)\"`), several separated by commas, drawn as the widest one; or its layers (`[{ x: 0, y: 1, blur: 2, color: \"#0000004d\" }]`); a layer without a color is the text color; `\"none\"`.",
    TextTransform = "textTransform": Text "\"none\" | \"uppercase\" | \"lowercase\" | \"capitalize\"",
    TextAlign = "textAlign": Text "\"auto\" | \"left\" | \"center\" | \"right\" | \"justify\" | \"start\" | \"end\"" "`left` and `right` keep their sides in right-to-left layouts; `start` and `end` follow the direction.",
    TextIndent = "textIndent": Text "number | `${number}em`" "CSS's `text-indent`: how far the first line of every paragraph starts from the block's leading edge, in points or in `em` of the font size; a negative value is 0 (the first line does not hang into the margin on every platform the same way). Default 0.",
    PlaceholderColor = "placeholderColor": Input "ColorValue" "An input's placeholder (`placeholder:text-*`).",
    SelectionColor = "selectionColor": Text "ColorValue" "An input's or a selectable text's selection highlight (`selection:bg-*`); iOS draws an input's caret in it too, unless `caretColor` is set (UIKit tints both with one color).",
    CaretColor = "caretColor": Input "ColorValue" "CSS's `caret-color`: an input's caret (`caret-*`); on iOS also its selection highlight (UIKit tints both with one color).",
    Fill = "fill": View "\"none\" | \"currentColor\" | ColorValue" "What the shapes a component draws are filled with (CSS's and SVG's `fill`, inherited; `fill-*`): a chart's areas.",
    Stroke = "stroke": View "\"none\" | \"currentColor\" | ColorValue" "What the outlines of the shapes a component draws are painted with (CSS's and SVG's `stroke`, inherited; `stroke-<color>`): a chart's lines and grid lines.",
    StrokeWidth = "strokeWidth": View "number | string" "The width of those outlines, a length (CSS's and SVG's `stroke-width`, inherited, 1 by default; `stroke-<number>`).",
    StrokeDasharray = "strokeDasharray": View "number | string" "The dashes and gaps of those outlines, lengths separated by spaces or commas, an odd list repeated, or `none` (CSS's and SVG's `stroke-dasharray`, inherited).",
    NumberOfLines = "numberOfLines": Text "number" "The most lines a `<Text>` shows (CSS's `line-clamp`, class `line-clamp-*`); 0 shows them all.",
    TextOverflow = "textOverflow": Text "\"ellipsis\" | \"clip\" | \"ellipsis-start\" | \"ellipsis-middle\"" "CSS's `text-overflow`: how a clamped `<Text>` is cut, with an ellipsis at its end (the default), clipped, or with the ellipsis at its start or in its middle.",
    UserSelect = "userSelect": View "\"auto\" | \"none\" | \"text\"" "CSS's `user-select`: whether a `<Text>` can be selected (`\"text\"`) or not (`\"none\"`); a view's reaches the texts in it; `\"auto\"` leaves it to the view around it, else to the platform.",
    PointerEvents = "pointerEvents": View "\"auto\" | \"none\" | \"box-none\" | \"box-only\"" "CSS's `pointer-events`: `\"none\"` takes no touches, for the view and the views in it unless one says `\"auto\"`; `\"box-none\"` takes none on the view itself, only on the views in it; `\"box-only\"` takes them on the view itself, never on the views in it.",
    VerticalAlign = "verticalAlign": View "\"baseline\" | \"text-top\" | \"text-bottom\" | \"middle\" | \"sub\" | \"super\" | number | `${number}px` | `${number}rem` | `${number}%`" "Where a view or image inside a `<Text>` sits in its line (CSS `vertical-align`, `align-*`): on the baseline (the default; a view with text in it by the baseline of its first line of text, as an `inline-flex` box, else by its bottom edge, as an image), its top or bottom at the top or bottom of the text's font, or its middle half the font's x height above the baseline. `\"sub\"`, `\"super\"` and a length (points; a percentage is of the line height) move the baseline it stands on down or up from the text's: on a nested `<Text>` they shift its characters (`<sup>`, `<sub>`), which take no other value. The line grows to hold it.",
}

/// A style property value as read from JS.
#[derive(Debug, Clone, Copy)]
pub enum StyleValue<'a> {
    /// A number.
    Number(f32),
    /// A string.
    Str(&'a str),
    /// `null` / `undefined`: resets the property to its default.
    Null,
}

/// CSS's `line-height` (`lineHeight`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LineHeight {
    /// The font's own (`normal`).
    #[default]
    Normal,
    /// Points (`"20px"`).
    Points(Points),
    /// A multiple of the font size, which nested texts take with their own
    /// size (a number: `1.5`).
    Multiple(f32),
    /// A multiple of the element's own font size, which nested texts take
    /// as points (`"1.5em"`, `"150%"`).
    Em(f32),
}

impl From<Points> for LineHeight {
    fn from(points: Points) -> Self {
        LineHeight::Points(points)
    }
}

impl From<crate::geometry::Rems> for LineHeight {
    fn from(rems: crate::geometry::Rems) -> Self {
        LineHeight::Points(rems.to_points(crate::geometry::REM_SIZE))
    }
}

impl From<crate::geometry::AbsoluteLength> for LineHeight {
    fn from(length: crate::geometry::AbsoluteLength) -> Self {
        LineHeight::Points(length.to_points(crate::geometry::REM_SIZE))
    }
}

/// A grid template as a style holds it (`gridTemplateColumns`).
#[derive(Debug, Clone, PartialEq)]
pub struct GridTemplateValue(Rc<grid::Template>);

/// A style property's value, parsed ([`StyleKey::parse_value`]): what
/// [`Style::apply_value`] sets without parsing. TSX styles are parsed into
/// it once; classes and Rust's typed styles make it directly.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValue {
    /// The property's default (`null`).
    Default,
    /// `display`.
    Display(Display),
    /// `boxSizing`.
    BoxSizing(taffy::BoxSizing),
    /// `position`: Taffy's, then whether it is `fixed` and `sticky`.
    Position(Position, bool, bool),
    /// `flexDirection`.
    FlexDirection(FlexDirection),
    /// `flexWrap`.
    FlexWrap(FlexWrap),
    /// `flex`: grow, shrink and basis.
    Flex(OrderedFloat<f32>, OrderedFloat<f32>, Dimension),
    /// A number (`flexGrow`, `zIndex`, `opacity`).
    Number(OrderedFloat<f32>),
    /// A number or none (`aspectRatio`).
    OptNumber(Option<OrderedFloat<f32>>),
    /// A size (`width`, `flexBasis`).
    Dimension(Dimension),
    /// A length, a percentage or `auto` (`margin`, `top`, `minWidth`).
    Lpa(LengthPercentageAuto),
    /// A length or a percentage (`padding`, `gap`).
    Lp(LengthPercentage),
    /// [`PropertyValue::Lpa`] or unset (`marginStart`).
    OptLpa(Option<LengthPercentageAuto>),
    /// [`PropertyValue::Lp`] or unset (`paddingStart`).
    OptLp(Option<LengthPercentage>),
    /// Points (`borderWidth`, `borderRadius`, `outlineWidth`).
    Points(Points),
    /// Points or unset (`fontSize`, a corner's radius).
    OptPoints(Option<Points>),
    /// `alignContent`, `justifyContent`.
    AlignContent(AlignContent),
    /// `alignItems`, `alignSelf` (`None`: `auto`), `justifyItems`.
    AlignItems(Option<AlignItems>),
    /// `verticalAlign`.
    VerticalAlign(VerticalAlign),
    /// Right to left (`Some(true)`), left to right, or unset (`direction`,
    /// `writingDirection`, `fontStyle`'s italic).
    OptBool(Option<bool>),
    /// A flag (`overflow: hidden`, `visibility: hidden`, `borderCurve:
    /// continuous`, `backfaceVisibility: hidden`).
    Bool(bool),
    /// A color or unset.
    Color(Option<Color>),
    /// CSS's `currentColor`, written out: the node's text color.
    CurrentColor,
    /// A value that writes `currentColor` inside it, parsed with a
    /// stand-in color, and its text, parsed again with the node's color.
    Deferred(Box<str>, Box<PropertyValue>),
    /// `borderStyle`, `outlineStyle`: the style and whether it hides the
    /// line (`none`).
    BorderStyle(BorderStyle, bool),
    /// `objectFit` (`None`: the element's default).
    ObjectFit(Option<crate::ResizeMode>),
    /// `objectPosition`.
    ObjectPosition(ObjectPosition),
    /// A transform property's steps, each with its animated value if any.
    Transform(Box<[(TransformKind, f32, Option<crate::animation::NodeId>)]>),
    /// `transformOrigin`.
    TransformOrigin(TransformOrigin),
    /// `fontWeight`.
    FontWeight(Option<u16>),
    /// `lineHeight`.
    LineHeight(LineHeight),
    /// `fontFamily`.
    FontFamily(Option<FontFamily>),
    /// `letterSpacing`: points, or ems of the font size.
    LetterSpacing(Option<Points>, Option<OrderedFloat<f32>>),
    /// `textIndent`: points, or ems of the font size.
    TextIndent(Option<Points>, Option<OrderedFloat<f32>>),
    /// `fontSize`: points, or a multiple of the inherited font size.
    FontSize(Option<Points>, Option<OrderedFloat<f32>>),
    /// `textDecorationLine`.
    TextDecoration(Option<TextDecoration>),
    /// `fontVariant`.
    FontVariant(Option<FontVariant>),
    /// Explicit OpenType feature settings.
    FontFeatureSettings(Option<FontFeatureSettings>),
    /// `fontVariationSettings`.
    FontVariationSettings(Option<FontVariationSettings>),
    /// `textShadow`: the widest layer and whether it names its color.
    TextShadow(Option<(TextShadow, bool)>),
    /// `textTransform`.
    TextTransform(Option<TextTransform>),
    /// `textAlign`, and whether it is physical (`left` / `right`).
    TextAlign(Option<TextAlign>, bool),
    /// `boxShadow`'s layers, each with whether it names its color.
    Shadows(Rc<[(BoxShadow, bool)]>),
    /// `backgroundImage`, `maskImage`.
    Gradients(Rc<[Gradient]>),
    /// `clipPath` (`None`: `none`).
    ClipPath(Option<ClipPath>),
    /// `filter`, `backdropFilter`, each with whether a `drop-shadow()`
    /// names its color.
    Filters(Rc<[(Filter, bool)]>),
    /// `glassEffect`.
    GlassEffect(crate::Glass),
    /// `mixBlendMode`.
    BlendMode(BlendMode),
    /// `cursor`.
    Cursor(Cursor),
    /// Parsed CSS `transition` shorthand.
    Transitions(Rc<TransitionList>),
    /// `transitionProperty`.
    TransitionProps(TransitionProps),
    /// Milliseconds (durations, delays).
    Ms(OrderedFloat<f32>),
    /// A timing function's cubic Bézier control points.
    Easing([OrderedFloat<f32>; 4]),
    /// `transitionTimingFunction`'s `spring(stiffness, damping, mass)`.
    Spring(crate::element::Spring),
    /// `animationName`.
    Keyframes(Option<Keyframes>),
    /// `animationIterationCount` (`None`: forever).
    Iterations(Option<u32>),
    /// `fill`, `stroke` (`None`: unset, inherited).
    Paint(Option<SvgPaint>),
    /// `strokeDasharray` (empty: `none`).
    Dashes(Option<Arc<[Points]>>),
    /// A margin or padding of a length (points) plus an environment
    /// variable (`calc(env(safe-area-inset-top) + 8px)`).
    EnvLength(Points, EnvVar),
    /// `textAlignVertical`: 0% the top, 50% the middle, 100% the bottom.
    AlignVertical(Option<Percentage>),
    /// `numberOfLines` (`Some(0)`: no clamp).
    NumberOfLines(Option<u32>),
    /// `textOverflow`.
    TextOverflow(Option<EllipsizeMode>),
    /// `pointerEvents`.
    PointerEvents(Option<crate::props::PointerEvents>),
    /// `textDecorationStyle`.
    DecorationStyle(Option<DecorationStyle>),
    /// `fontSmoothing`.
    FontSmoothing(Option<FontSmoothing>),
    /// `gridTemplateColumns`, `gridTemplateRows`.
    GridTemplate(GridTemplateValue),
    /// `gridAutoColumns`, `gridAutoRows`.
    GridTracks(Rc<[taffy::TrackSizingFunction]>),
    /// `gridAutoFlow`.
    GridAutoFlow(taffy::GridAutoFlow),
    /// `gridColumn`, `gridRow`.
    GridLine(taffy::Line<taffy::GridPlacement<String>>),
    /// `gridColumnStart` and the other lines.
    GridPlacement(taffy::GridPlacement<String>),
}

impl PropertyValue {
    /// A grid template's value.
    pub(crate) fn grid_template(template: grid::Template) -> Self {
        PropertyValue::GridTemplate(GridTemplateValue(Rc::new(template)))
    }
}

impl Eq for PropertyValue {}

impl std::hash::Hash for PropertyValue {
    /// The variant and its payload: values that compare equal hash alike,
    /// and values that differ (a width's points, a padding's) hash apart,
    /// as the styles of Rust elements key their lowered rules by their
    /// declarations, which differ in little else. Floats hash as
    /// `OrderedFloat`s (`f32`'s `==` has `0.0 == -0.0`), taffy's lengths by
    /// the bits they compare by, lists by their length (their items are
    /// only compared). Every variant is matched, so a new one says how it
    /// hashes.
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::mem::discriminant;

        use PropertyValue as V;
        /// A taffy length as it compares: its tag and its value's bits.
        fn raw(length: taffy::CompactLength) -> (usize, u32) {
            (length.tag(), length.value().to_bits())
        }
        discriminant(self).hash(state);
        match self {
            V::Default | V::CurrentColor => {}
            V::Display(d) => discriminant(d).hash(state),
            V::BoxSizing(b) => discriminant(b).hash(state),
            V::Position(p, a, b) => (discriminant(p), a, b).hash(state),
            V::FlexDirection(d) => discriminant(d).hash(state),
            V::FlexWrap(w) => discriminant(w).hash(state),
            V::Flex(grow, shrink, basis) => (grow, shrink, raw(basis.into_raw())).hash(state),
            V::Number(n) | V::Ms(n) => n.hash(state),
            V::OptNumber(n) => n.hash(state),
            V::Dimension(d) => raw(d.into_raw()).hash(state),
            V::Lpa(l) => raw(l.into_raw()).hash(state),
            V::Lp(l) => raw(l.into_raw()).hash(state),
            V::OptLpa(l) => l.map(|l| raw(l.into_raw())).hash(state),
            V::OptLp(l) => l.map(|l| raw(l.into_raw())).hash(state),
            V::Points(p) => p.hash(state),
            V::OptPoints(p) => p.hash(state),
            V::AlignContent(a) => (discriminant(&a.keyword), discriminant(&a.safety)).hash(state),
            V::AlignItems(a) => a
                .map(|a| (discriminant(&a.keyword), discriminant(&a.safety)))
                .hash(state),
            V::VerticalAlign(v) => v.hash(state),
            V::OptBool(b) => b.hash(state),
            V::Bool(b) => b.hash(state),
            V::Color(c) => c.hash(state),
            V::Deferred(s, _) => s.hash(state),
            V::BorderStyle(s, b) => (discriminant(s), b).hash(state),
            V::ObjectFit(f) => f.as_ref().map(discriminant).hash(state),
            V::ObjectPosition(p) => {
                (p.x.from_end, p.x.offset, p.y.from_end, p.y.offset).hash(state)
            }
            V::Transform(steps) => steps.len().hash(state),
            V::TransformOrigin(o) => (o.x, o.y, o.z).hash(state),
            V::FontWeight(w) => w.hash(state),
            V::LineHeight(l) => {
                discriminant(l).hash(state);
                if let LineHeight::Points(Points(v)) | LineHeight::Multiple(v) | LineHeight::Em(v) =
                    l
                {
                    OrderedFloat(*v).hash(state);
                }
            }
            V::FontFamily(f) => f.hash(state),
            V::LetterSpacing(p, n) | V::FontSize(p, n) | V::TextIndent(p, n) => (p, n).hash(state),
            V::TextDecoration(d) => d.hash(state),
            V::FontVariant(v) => v.hash(state),
            V::FontFeatureSettings(v) => v.hash(state),
            V::FontVariationSettings(v) => v.hash(state),
            V::TextShadow(s) => s
                .map(|(s, b)| (s.color, s.offset_x, s.offset_y, s.radius, b))
                .hash(state),
            V::TextTransform(t) => t.hash(state),
            V::TextAlign(a, b) => (a.as_ref().map(discriminant), b).hash(state),
            V::Shadows(l) => l.len().hash(state),
            V::Gradients(l) => l.len().hash(state),
            V::ClipPath(c) => match c {
                None => {}
                Some(ClipPath::Inset(c)) => (c.offsets, c.fractions, c.radii).hash(state),
                Some(ClipPath::Polygon { fill_rule, points }) => {
                    (discriminant(fill_rule), points).hash(state)
                }
            },
            V::Filters(l) => l.len().hash(state),
            V::GlassEffect(g) => (discriminant(&g.effect), g.interactive).hash(state),
            V::BlendMode(m) => discriminant(m).hash(state),
            V::Cursor(c) => discriminant(c).hash(state),
            V::Transitions(tracks) => {
                for t in tracks
                    .first
                    .iter()
                    .chain(tracks.more.as_deref().unwrap_or_default())
                {
                    t.properties.0.hash(state);
                    (
                        OrderedFloat(t.duration),
                        OrderedFloat(t.delay),
                        t.easing.map(OrderedFloat),
                        t.spring
                            .map(|s| [s.stiffness, s.damping, s.mass].map(OrderedFloat)),
                    )
                        .hash(state);
                }
            }
            V::TransitionProps(p) => p.0.hash(state),
            V::Easing(e) => e.hash(state),
            V::Spring(s) => [s.stiffness, s.damping, s.mass]
                .map(OrderedFloat)
                .hash(state),
            V::Keyframes(k) => k.as_ref().map(discriminant).hash(state),
            V::Iterations(n) | V::NumberOfLines(n) => n.hash(state),
            V::Paint(p) => {
                p.as_ref().map(discriminant).hash(state);
                if let Some(SvgPaint::Color(c)) = p {
                    c.hash(state);
                }
            }
            V::Dashes(d) => d.as_deref().hash(state),
            V::EnvLength(p, var) => (p, discriminant(var)).hash(state),
            V::AlignVertical(p) => p.hash(state),
            V::TextOverflow(m) => m.hash(state),
            V::PointerEvents(p) => p.as_ref().map(discriminant).hash(state),
            V::DecorationStyle(s) => s.hash(state),
            V::FontSmoothing(s) => s.hash(state),
            V::GridTemplate(t) => t.0.0.len().hash(state),
            V::GridTracks(l) => l.len().hash(state),
            V::GridAutoFlow(f) => discriminant(f).hash(state),
            V::GridLine(l) => (discriminant(&l.start), discriminant(&l.end)).hash(state),
            V::GridPlacement(p) => discriminant(p).hash(state),
        }
    }
}

/// One declaration of a [`StylePatch`].
#[derive(Debug, Clone, PartialEq)]
pub enum StyleDecl {
    /// A property.
    Set(StyleKey, PropertyValue),
    /// Sets a transform property to its steps, each driven by an animated
    /// value when it has one (the amount is then the identity until it is
    /// bound): the steps of other properties stay.
    SetTransform(
        TransformProperty,
        Box<[(TransformKind, f32, Option<crate::animation::NodeId>)]>,
    ),
    /// Appends a transform step after every property's, driven by an
    /// animated value when given (a Rust component's `bind_transform`).
    Transform(TransformKind, f32, Option<crate::animation::NodeId>),
    /// A property driven by a native animation node.
    Animated(crate::animation::AnimationProp, crate::animation::NodeId),
    /// A value the property takes unless a class or the style itself sets
    /// it (`display: "flex"`'s row, as CSS's): applied before the classes
    /// ([`StylePatch::apply_defaults`]), never by [`StyleDecl::apply`].
    Default(StyleKey, PropertyValue),
    /// The color property is the node's text color unless a class or the
    /// style sets it: CSS's `currentColor`, the color of a border or an
    /// outline whose width the style sets. Applied before the classes, as
    /// [`StyleDecl::Default`].
    CurrentColor(StyleKey),
}

impl StyleDecl {
    /// Applies the declaration to `style`.
    pub fn apply(&self, style: &mut Style) -> Result<(), StyleError> {
        match self {
            StyleDecl::Set(key, value) => style.apply_value(*key, value),
            StyleDecl::SetTransform(property, steps) => style.set_transform(*property, steps),
            StyleDecl::Transform(kind, amount, node) => {
                // The bound steps are the list's last part: they go at its end.
                let index = style
                    .view
                    .transform
                    .push(*kind, *amount)
                    .ok_or(StyleError::InvalidValue)?;
                style.pending.transform_counts[TRANSFORM_PARTS - 1] += 1;
                if let Some(node) = node {
                    style
                        .animated
                        .push((crate::animation::AnimationProp::Transform(index), *node));
                }
                Ok(())
            }
            StyleDecl::Animated(prop, node) => {
                style.animated.push((*prop, *node));
                Ok(())
            }
            StyleDecl::Default(..) | StyleDecl::CurrentColor(_) => Ok(()),
        }
    }
}

/// A style as written (`style={...}`): its declarations in order (the
/// shorthands of [`StylePatch::set`] before their longhands), kept so the
/// core can apply them again over class styles when those change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StylePatch {
    decls: Vec<StyleDecl>,
}

impl StylePatch {
    /// Applies `decl` to `style` and records it if it applied. A default
    /// ([`StyleDecl::Default`]) applies unless the patch sets the property.
    pub fn push(&mut self, style: &mut Style, decl: StyleDecl) -> Result<(), StyleError> {
        match &decl {
            StyleDecl::Default(key, value) if !self.sets(*key) => {
                style.apply_value(*key, value)?;
            }
            decl => decl.apply(style)?,
        }
        self.decls.push(decl);
        Ok(())
    }

    /// Sets property `key` of the style object this patch records on
    /// `style`, and records it. As in React Native, a longhand
    /// (`borderTopWidth`, `marginHorizontal`, `flexGrow`, ...) wins over
    /// its shorthand (`borderWidth`, `margin`, `flex`) and a logical
    /// `start` / `end` property wins over its physical horizontal
    /// counterpart in one object whatever their order: a shorthand or
    /// physical side set after them is recorded before them, and they
    /// apply again; a `null` longhand is unset, so its shorthand shows.
    pub fn set(
        &mut self,
        style: &mut Style,
        key: &str,
        value: StyleValue<'_>,
    ) -> Result<(), StyleError> {
        let key = StyleKey::parse(key).ok_or(StyleError::UnknownProperty)?;
        if matches!(value, StyleValue::Null) && self.has_shorthand_of(key) {
            return Ok(());
        }
        let parsed = key.parse_value(value)?;
        style.apply_value(key, &parsed)?;
        if key == StyleKey::Display && matches!(value, StyleValue::Str("flex")) {
            // A CSS flex container is a row unless a direction is set
            // (by a class or this style, before or after).
            let row = PropertyValue::FlexDirection(FlexDirection::Row);
            if !self.sets(StyleKey::FlexDirection) {
                let _ = style.apply_value(StyleKey::FlexDirection, &row);
            }
            self.decls
                .push(StyleDecl::Default(StyleKey::FlexDirection, row));
        }
        if matches!(
            key,
            StyleKey::BoxShadow | StyleKey::TextShadow | StyleKey::Filter
        ) {
            // Its layers (`drop-shadow()`s) without a color are the text
            // color's: as a width's.
            let colorless = match key {
                StyleKey::BoxShadow => style.pending.current_shadows != 0,
                StyleKey::Filter => style.pending.current_drop_shadows != 0,
                _ => style.pending.current_text_shadow,
            };
            if colorless {
                self.insert_current_color(key);
            } else {
                self.decls.retain(|d| *d != StyleDecl::CurrentColor(key));
            }
        }
        if let Some(color) = key.current_color()
            && !matches!(value, StyleValue::Null)
        {
            self.insert_current_color(color);
        }
        let decl = StyleDecl::Set(key, parsed);
        let longhands = key.longhands();
        let after = if !longhands.is_empty() {
            longhands
        } else {
            key.logical_counterparts()
        };
        let Some(at) = self
            .decls
            .iter()
            .position(|d| matches!(d, StyleDecl::Set(k, _) if after.contains(k)))
        else {
            self.decls.push(decl);
            return Ok(());
        };
        if !longhands.is_empty() {
            // Nulls set before are dropped (the shorthand shows); the others
            // apply again over it.
            self.decls.retain(
                |d| !matches!(d, StyleDecl::Set(k, PropertyValue::Default) if longhands.contains(k)),
            );
        }
        let at = at.min(self.decls.len());
        self.decls.insert(at, decl);
        for d in &self.decls[at + 1..] {
            if let StyleDecl::Set(k, v) = d
                && after.contains(k)
            {
                let _ = style.apply_value(*k, v);
            }
        }
        Ok(())
    }

    /// Whether a shorthand of `key` is recorded.
    fn has_shorthand_of(&self, key: StyleKey) -> bool {
        self.decls
            .iter()
            .any(|d| matches!(d, StyleDecl::Set(k, _) if k.longhands().contains(&key)))
    }

    /// Records that `key` is the node's text color where nothing sets it
    /// ([`StyleDecl::CurrentColor`]), once. These are kept first and in key
    /// order: they apply before the classes in any order, so styles that
    /// set the same keys compare equal.
    fn insert_current_color(&mut self, key: StyleKey) {
        let decl = StyleDecl::CurrentColor(key);
        if self.decls.contains(&decl) {
            return;
        }
        let at = self
            .decls
            .iter()
            .take_while(
                |d| matches!(d, StyleDecl::CurrentColor(k) if (*k as usize) < (key as usize)),
            )
            .count();
        self.decls.insert(at, decl);
    }

    /// Whether a declaration sets `key`.
    fn sets(&self, key: StyleKey) -> bool {
        self.decls
            .iter()
            .any(|d| matches!(d, StyleDecl::Set(k, _) if *k == key))
    }

    /// Applies every declaration to `style`, in order.
    pub fn apply(&self, style: &mut Style) {
        for decl in &self.decls {
            // Declarations were checked when they were recorded.
            let _ = decl.apply(style);
        }
    }

    /// Applies the values the style gives properties that nothing sets
    /// ([`StyleDecl::Default`], [`StyleDecl::CurrentColor`] with `current`,
    /// the node's text color): to the style before its classes, which
    /// [`StylePatch::apply`] then follows.
    pub fn apply_defaults(&self, style: &mut Style, current: Color) {
        for decl in &self.decls {
            match decl {
                StyleDecl::Default(key, value) => {
                    let _ = style.apply_value(*key, value);
                }
                // A shadow's colorless layers take the color once the
                // style is in place ([`Style::apply_current_color`]).
                StyleDecl::CurrentColor(
                    StyleKey::BoxShadow | StyleKey::TextShadow | StyleKey::Filter,
                ) => {}
                StyleDecl::CurrentColor(key) => style.set_color(*key, current),
                _ => {}
            }
        }
    }

    /// Whether a color of the style is the node's text color
    /// ([`StyleDecl::CurrentColor`]): it is styled again when the color
    /// it inherits changes.
    pub fn reads_current_color(&self) -> bool {
        // A side's color is set by its own key or by `borderColor`.
        let set = |k: StyleKey| match k {
            // A colorless shadow layer reads it for as long as it is there.
            StyleKey::BoxShadow | StyleKey::TextShadow | StyleKey::Filter => false,
            StyleKey::OutlineColor | StyleKey::BorderColor => self.sets(k),
            _ => self.sets(k) || self.sets(StyleKey::BorderColor),
        };
        self.decls.iter().any(|d| match d {
            StyleDecl::CurrentColor(k) => !set(*k),
            // `currentColor` written out, or inside a value.
            StyleDecl::Set(_, PropertyValue::CurrentColor | PropertyValue::Deferred(..)) => true,
            _ => false,
        })
    }

    /// Whether there are no declarations.
    pub fn is_empty(&self) -> bool {
        self.decls.is_empty()
    }

    /// The declarations.
    pub fn decls(&self) -> &[StyleDecl] {
        &self.decls
    }
}

impl StyleKey {
    /// The color a width property draws in, CSS's `currentColor` unless
    /// something sets it.
    fn current_color(self) -> Option<StyleKey> {
        use StyleKey as K;
        Some(match self {
            K::BorderWidth => K::BorderColor,
            K::BorderTopWidth => K::BorderTopColor,
            K::BorderRightWidth => K::BorderRightColor,
            K::BorderBottomWidth => K::BorderBottomColor,
            K::BorderLeftWidth => K::BorderLeftColor,
            K::BorderStartWidth => K::BorderStartColor,
            K::BorderEndWidth => K::BorderEndColor,
            K::OutlineWidth => K::OutlineColor,
            _ => return None,
        })
    }

    /// The properties that override this shorthand in a style object
    /// whatever their order (Yoga takes an edge's own value before its
    /// axis' and that of all edges, `flexGrow` before `flex`).
    fn longhands(self) -> &'static [StyleKey] {
        use StyleKey as K;
        match self {
            K::Margin => &[
                K::MarginHorizontal,
                K::MarginVertical,
                K::MarginTop,
                K::MarginRight,
                K::MarginBottom,
                K::MarginLeft,
                K::MarginStart,
                K::MarginEnd,
            ],
            K::MarginHorizontal => &[K::MarginLeft, K::MarginRight, K::MarginStart, K::MarginEnd],
            K::MarginVertical => &[K::MarginTop, K::MarginBottom],
            K::Padding => &[
                K::PaddingHorizontal,
                K::PaddingVertical,
                K::PaddingTop,
                K::PaddingRight,
                K::PaddingBottom,
                K::PaddingLeft,
                K::PaddingStart,
                K::PaddingEnd,
            ],
            K::PaddingHorizontal => &[
                K::PaddingLeft,
                K::PaddingRight,
                K::PaddingStart,
                K::PaddingEnd,
            ],
            K::PaddingVertical => &[K::PaddingTop, K::PaddingBottom],
            K::BorderWidth => &[
                K::BorderTopWidth,
                K::BorderRightWidth,
                K::BorderBottomWidth,
                K::BorderLeftWidth,
                K::BorderStartWidth,
                K::BorderEndWidth,
            ],
            K::BorderColor => &[
                K::BorderTopColor,
                K::BorderRightColor,
                K::BorderBottomColor,
                K::BorderLeftColor,
                K::BorderStartColor,
                K::BorderEndColor,
            ],
            K::Transition => &[
                K::TransitionProperty,
                K::TransitionDuration,
                K::TransitionDelay,
                K::TransitionTimingFunction,
            ],
            K::Gap => &[K::RowGap, K::ColumnGap],
            K::Flex => &[K::FlexGrow, K::FlexShrink, K::FlexBasis],
            K::GridColumn => &[K::GridColumnStart, K::GridColumnEnd],
            K::GridRow => &[K::GridRowStart, K::GridRowEnd],
            _ => &[],
        }
    }

    /// Logical `start` / `end` properties that take precedence over this
    /// physical horizontal property within a single style object regardless of
    /// key order (matching Yoga and avoiding JS spread / array-merge key-slot
    /// dependence). Kept separate from [`Self::longhands`] so physical writes
    /// still respect declaration order across layers and do not drop deferred
    /// logical values or null-reset logical properties.
    fn logical_counterparts(self) -> &'static [StyleKey] {
        use StyleKey as K;
        match self {
            K::Left | K::Right => &[K::Start, K::End],
            K::MarginLeft | K::MarginRight => &[K::MarginStart, K::MarginEnd],
            K::PaddingLeft | K::PaddingRight => &[K::PaddingStart, K::PaddingEnd],
            K::BorderLeftWidth | K::BorderRightWidth => &[K::BorderStartWidth, K::BorderEndWidth],
            K::BorderLeftColor | K::BorderRightColor => &[K::BorderStartColor, K::BorderEndColor],
            K::BorderTopLeftRadius | K::BorderTopRightRadius => {
                &[K::BorderTopStartRadius, K::BorderTopEndRadius]
            }
            K::BorderBottomLeftRadius | K::BorderBottomRightRadius => {
                &[K::BorderBottomStartRadius, K::BorderBottomEndRadius]
            }
            _ => &[],
        }
    }
}

/// Why a style property was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleError {
    /// The property name is not supported.
    UnknownProperty,
    /// The value has the wrong type or format.
    InvalidValue,
}

enum Len {
    Px(f32),
    Pct(f32),
    Auto,
}

impl Len {
    fn parse(v: StyleValue<'_>) -> Result<Len, StyleError> {
        match v {
            StyleValue::Number(n) => Ok(Len::Px(n)),
            StyleValue::Str("auto") => Ok(Len::Auto),
            StyleValue::Str(s) => s
                .strip_suffix('%')
                .and_then(css::number)
                .map(|p| Len::Pct(p / 100.0))
                .ok_or(StyleError::InvalidValue),
            StyleValue::Null => Ok(Len::Auto),
        }
    }

    /// A size: CSS takes none below zero, and the layout cannot take one
    /// that is not a number or is endless (a negative maximum or width
    /// shrank the box to nothing instead of leaving it unbounded).
    fn size(self) -> Result<Len, StyleError> {
        match self {
            Len::Px(v) | Len::Pct(v) if !v.is_finite() || v < 0.0 => Err(StyleError::InvalidValue),
            len => Ok(len),
        }
    }

    fn dim(self) -> Dimension {
        match self {
            Len::Px(v) => Dimension::length(v),
            Len::Pct(v) => Dimension::percent(v),
            Len::Auto => Dimension::auto(),
        }
    }

    fn lpa(self) -> LengthPercentageAuto {
        match self {
            Len::Px(v) => LengthPercentageAuto::length(v),
            Len::Pct(v) => LengthPercentageAuto::percent(v),
            Len::Auto => LengthPercentageAuto::auto(),
        }
    }

    fn lp(self) -> Result<LengthPercentage, StyleError> {
        match self {
            Len::Px(v) => Ok(LengthPercentage::length(v)),
            Len::Pct(v) => Ok(LengthPercentage::percent(v)),
            Len::Auto => Err(StyleError::InvalidValue),
        }
    }
}

/// Intrinsic sizes are delegated to Taffy's sizing algorithms.
fn dimension(value: StyleValue<'_>) -> Result<Dimension, StyleError> {
    Ok(match value {
        StyleValue::Str("min-content") => Dimension::min_content(),
        StyleValue::Str("max-content") => Dimension::max_content(),
        StyleValue::Str("fit-content") => Dimension::fit_content(),
        value => Len::parse(value)?.size()?.dim(),
    })
}

/// A zero-default length: `null` resets to 0 rather than `auto`.
fn lp_or_zero(v: StyleValue<'_>) -> Result<LengthPercentage, StyleError> {
    match v {
        StyleValue::Null => Ok(LengthPercentage::length(0.0)),
        v => Len::parse(v)?.lp(),
    }
}

fn opt_lpa(v: StyleValue<'_>) -> Result<Option<LengthPercentageAuto>, StyleError> {
    match v {
        StyleValue::Null => Ok(None),
        v => Ok(Some(Len::parse(v)?.lpa())),
    }
}

fn opt_lp(v: StyleValue<'_>) -> Result<Option<LengthPercentage>, StyleError> {
    match v {
        StyleValue::Null => Ok(None),
        v => Ok(Some(Len::parse(v)?.lp()?)),
    }
}

/// Whether a value of `key` may write `currentColor` inside it (CSS's
/// properties that take a color, alone or in a gradient, a shadow or a
/// filter; `color` itself takes it alone: the inherited color).
fn defers_current_color(key: StyleKey) -> bool {
    matches!(
        key,
        StyleKey::BackgroundImage
            | StyleKey::MaskImage
            | StyleKey::Filter
            | StyleKey::BackdropFilter
            | StyleKey::BoxShadow
            | StyleKey::TextShadow
    ) || current_bits(key).is_some()
}

/// The color properties `currentColor` fills, by bit of
/// `Pending::current_colors` ([`current_bits`]).
const CURRENT_KEYS: [StyleKey; 11] = [
    StyleKey::BorderTopColor,
    StyleKey::BorderRightColor,
    StyleKey::BorderBottomColor,
    StyleKey::BorderLeftColor,
    StyleKey::BorderStartColor,
    StyleKey::BorderEndColor,
    StyleKey::OutlineColor,
    StyleKey::BackgroundColor,
    StyleKey::TextDecorationColor,
    StyleKey::CaretColor,
    StyleKey::TintColor,
];

const BORDER_PHYSICAL_BITS: u16 = 0b00_1111;
const BORDER_LOGICAL_BITS: u16 = 0b11_0000;
const BORDER_ALL_BITS: u16 = BORDER_PHYSICAL_BITS | BORDER_LOGICAL_BITS;

/// The bits of [`CURRENT_KEYS`] color property `key` sets (`borderColor`:
/// every physical and logical side's), if it takes `currentColor`.
fn current_bits(key: StyleKey) -> Option<u16> {
    if key == StyleKey::BorderColor {
        return Some(BORDER_ALL_BITS);
    }
    let bit = CURRENT_KEYS.iter().position(|k| *k == key)?;
    Some(1 << bit)
}

/// A minimum size: unset is 0, as in Yoga, so that flex items shrink
/// without measuring their content (React Native's layout, NSH's
/// default); `auto` is CSS's automatic minimum, which keeps a flex item
/// from shrinking below its content's min-content size.
fn min_len(v: StyleValue<'_>) -> Result<LengthPercentageAuto, StyleError> {
    match v {
        StyleValue::Null => Ok(LengthPercentageAuto::length(0.0)),
        v => Ok(Len::parse(v)?.size()?.lpa()),
    }
}

fn lpa_or_zero(v: StyleValue<'_>) -> Result<LengthPercentageAuto, StyleError> {
    match v {
        StyleValue::Null => Ok(LengthPercentageAuto::length(0.0)),
        v => Ok(Len::parse(v)?.lpa()),
    }
}

fn number(v: StyleValue<'_>, default: f32) -> Result<f32, StyleError> {
    match v {
        StyleValue::Number(n) => Ok(n),
        StyleValue::Null => Ok(default),
        StyleValue::Str(_) => Err(StyleError::InvalidValue),
    }
}

/// A frame rate in Hz as an animation asks for one: a positive, finite
/// number (anything else asks for none: the screen's highest).
pub(crate) fn frame_rate(hz: Option<f32>) -> Option<f32> {
    hz.filter(|hz| hz.is_finite() && *hz > 0.0)
}

fn opt_number(v: StyleValue<'_>) -> Result<Option<f32>, StyleError> {
    match v {
        StyleValue::Number(n) => Ok(Some(n)),
        StyleValue::Null => Ok(None),
        StyleValue::Str(_) => Err(StyleError::InvalidValue),
    }
}

fn opt_points(v: StyleValue<'_>) -> Result<Option<Points>, StyleError> {
    Ok(opt_number(v)?.map(px))
}

fn color(v: StyleValue<'_>) -> Result<Option<Color>, StyleError> {
    match v {
        StyleValue::Str(s) => Color::parse(s).map(Some).ok_or(StyleError::InvalidValue),
        StyleValue::Null => Ok(None),
        StyleValue::Number(_) => Err(StyleError::InvalidValue),
    }
}

/// A `fill` / `stroke` value; `inherit` is unset, since they inherit.
fn svg_paint(v: StyleValue<'_>) -> Result<Option<SvgPaint>, StyleError> {
    let StyleValue::Str(s) = v else {
        return match v {
            StyleValue::Null => Ok(None),
            _ => Err(StyleError::InvalidValue),
        };
    };
    let s = s.trim();
    Ok(if s.eq_ignore_ascii_case("none") {
        Some(SvgPaint::None)
    } else if s.eq_ignore_ascii_case("currentcolor") {
        Some(SvgPaint::CurrentColor)
    } else if s.eq_ignore_ascii_case("inherit") {
        None
    } else {
        Some(SvgPaint::Color(
            Color::parse(s).ok_or(StyleError::InvalidValue)?,
        ))
    })
}

/// A `strokeDasharray` value: lengths (no negatives) separated by commas
/// and / or spaces, or `none` (empty); one whose lengths add up to zero is
/// a solid line, as in SVG.
fn dasharray(v: StyleValue<'_>) -> Result<Option<Arc<[Points]>>, StyleError> {
    let lengths: Vec<Points> = match v {
        StyleValue::Null => return Ok(None),
        StyleValue::Number(n) if n >= 0.0 => vec![px(n)],
        StyleValue::Number(_) => return Err(StyleError::InvalidValue),
        StyleValue::Str(s) if s.trim().eq_ignore_ascii_case("none") => Vec::new(),
        StyleValue::Str(s) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(|part| match css::length(part) {
                Some(n) if n >= 0.0 => Ok(px(n)),
                _ => Err(StyleError::InvalidValue),
            })
            .collect::<Result<_, _>>()?,
    };
    if lengths.iter().all(|l| l.0 == 0.0) {
        return Ok(Some(Arc::from([])));
    }
    Ok(Some(lengths.into()))
}

fn keyword<'a>(v: StyleValue<'a>) -> Result<Option<&'a str>, StyleError> {
    match v {
        StyleValue::Str(s) => Ok(Some(s)),
        StyleValue::Null => Ok(None),
        StyleValue::Number(_) => Err(StyleError::InvalidValue),
    }
}

fn align_items(v: StyleValue<'_>) -> Result<Option<AlignItems>, StyleError> {
    Ok(match keyword(v)? {
        None => None,
        Some("flex-start") => Some(AlignItems::FLEX_START),
        Some("flex-end") => Some(AlignItems::FLEX_END),
        // CSS's logical keywords: the writing direction's start and end
        // (right to left, `start` is the right), not the flex direction's.
        Some("start") => Some(AlignItems::START),
        Some("end") => Some(AlignItems::END),
        Some("self-start") => Some(AlignItems::SELF_START),
        Some("self-end") => Some(AlignItems::SELF_END),
        Some("center") => Some(AlignItems::CENTER),
        Some("stretch") => Some(AlignItems::STRETCH),
        Some("baseline") => Some(AlignItems::BASELINE),
        // CSS's `normal`: `stretch` for items without an aspect ratio.
        Some("normal") => Some(AlignItems::NORMAL),
        Some(_) => return Err(StyleError::InvalidValue),
    })
}

/// `alignContent` / `justifyContent`; unset (null, `normal`) is CSS's
/// `normal`, which [`resolve_normal_alignment`] makes React Native's
/// `flex-start` outside grids.
fn align_content(v: StyleValue<'_>) -> Result<AlignContent, StyleError> {
    Ok(match keyword(v)? {
        None | Some("normal") => AlignContent::NORMAL,
        Some("flex-start") => AlignContent::FLEX_START,
        Some("flex-end") => AlignContent::FLEX_END,
        Some("start") => AlignContent::START,
        Some("end") => AlignContent::END,
        Some("center") => AlignContent::CENTER,
        Some("stretch") => AlignContent::STRETCH,
        Some("space-between") => AlignContent::SPACE_BETWEEN,
        Some("space-around") => AlignContent::SPACE_AROUND,
        Some("space-evenly") => AlignContent::SPACE_EVENLY,
        Some(_) => return Err(StyleError::InvalidValue),
    })
}

fn font_weight(v: StyleValue<'_>) -> Result<Option<u16>, StyleError> {
    Ok(match v {
        StyleValue::Null => None,
        StyleValue::Number(n) => Some((n as u16).clamp(100, 900)),
        StyleValue::Str("normal") => Some(400),
        StyleValue::Str("bold") => Some(700),
        StyleValue::Str(s) => Some(
            s.parse::<u16>()
                .map_err(|_| StyleError::InvalidValue)?
                .clamp(100, 900),
        ),
    })
}

/// A length in points from a number or a string (`"2px"`, `"0.5rem"`).
fn length_value(v: StyleValue<'_>, default: f32) -> Result<f32, StyleError> {
    match v {
        StyleValue::Number(n) => Ok(n),
        StyleValue::Str(s) => css::length(s).ok_or(StyleError::InvalidValue),
        StyleValue::Null => Ok(default),
    }
}

/// Milliseconds from a number or `"150ms"` / `"0.2s"`.
fn duration(v: StyleValue<'_>) -> Result<f32, StyleError> {
    match v {
        StyleValue::Number(n) => Ok(n.max(0.0)),
        StyleValue::Null => Ok(0.0),
        StyleValue::Str(s) => milliseconds(s.trim())
            .map(|n| n.max(0.0))
            .ok_or(StyleError::InvalidValue),
    }
}

fn milliseconds(s: &str) -> Option<f32> {
    if let Some(n) = css::strip_unit(s, "ms") {
        css::number(n)
    } else if let Some(n) = css::strip_unit(s, "s") {
        css::number(n).map(|n| n * 1000.0)
    } else {
        css::number(s)
    }
}

/// A CSS timing function as cubic Bézier control points.
fn timing_function(v: StyleValue<'_>) -> Result<[f32; 4], StyleError> {
    let Some(s) = keyword(v)? else {
        return Ok(Transition::EASE);
    };
    Ok(match s.trim() {
        "linear" => [0.0, 0.0, 1.0, 1.0],
        "ease" => Transition::EASE,
        "ease-in" => [0.42, 0.0, 1.0, 1.0],
        "ease-out" => [0.0, 0.0, 0.58, 1.0],
        "ease-in-out" => [0.42, 0.0, 0.58, 1.0],
        s => cubic_bezier_function(s).ok_or(StyleError::InvalidValue)?,
    })
}

/// A CSS `cubic-bezier(x1, y1, x2, y2)` timing function. Per CSS Easing
/// Functions Level 1, `x1` and `x2` must be in `0..=1`; `y1` and `y2` may
/// overshoot outside `0..=1`.
pub(crate) fn cubic_bezier_function(s: &str) -> Option<[f32; 4]> {
    let args = s.strip_prefix("cubic-bezier(")?.strip_suffix(')')?;
    let mut parts = args.split(',').map(css::number);
    let [x1, y1, x2, y2] = [
        parts.next()??,
        parts.next()??,
        parts.next()??,
        parts.next()??,
    ];
    if parts.next().is_some() {
        return None;
    }
    ((0.0..=1.0).contains(&x1) && (0.0..=1.0).contains(&x2)).then_some([x1, y1, x2, y2])
}

/// `spring(stiffness, damping)` or `spring(stiffness, damping, mass)`, NSH's
/// timing function past CSS's: `None` for any other value, an error for a
/// spring that cannot settle (a stiffness, damping or mass that is not
/// positive).
fn spring_function(s: &str) -> Option<Result<crate::element::Spring, StyleError>> {
    let args = s.trim().strip_prefix("spring(")?.strip_suffix(')')?;
    let n: Option<Vec<f32>> = args.split(',').map(css::number).collect();
    let spring = match n.as_deref() {
        Some(&[stiffness, damping]) => (stiffness, damping, 1.0),
        Some(&[stiffness, damping, mass]) => (stiffness, damping, mass),
        _ => return Some(Err(StyleError::InvalidValue)),
    };
    Some(spring_of(spring).ok_or(StyleError::InvalidValue))
}

/// A spring of `(stiffness, damping, mass)` that settles: each positive
/// and finite.
pub(crate) fn spring_of(
    (stiffness, damping, mass): (f32, f32, f32),
) -> Option<crate::element::Spring> {
    [stiffness, damping, mass]
        .iter()
        .all(|v| v.is_finite() && *v > 0.0)
        .then(|| crate::element::Spring {
            stiffness,
            damping,
            mass,
            ..crate::element::Spring::default()
        })
}

/// Disjoint groups compiled once when the class or inline style is parsed.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct TransitionList {
    first: Option<Transition>,
    more: Option<Arc<[Transition]>>,
}

fn transitions(value: &str) -> Result<TransitionList, StyleError> {
    if value.trim() == "none" {
        return Ok(TransitionList {
            first: Some(Transition {
                properties: TransitionProps(0),
                ..Default::default()
            }),
            more: None,
        });
    }
    let mut tracks = Vec::new();
    for item in css::split_top(value, ',') {
        let mut t = Transition::default();
        let mut property = false;
        let mut easing = false;
        let mut times = 0;
        if item.is_empty() {
            return Err(StyleError::InvalidValue);
        }
        for word in css::words(item) {
            if let Some(props) = transition_properties(word) {
                if property || word == "none" {
                    return Err(StyleError::InvalidValue);
                }
                property = true;
                t.properties = props;
            } else if let Some(ms) = milliseconds(word) {
                if ms < 0.0 || !ms.is_finite() {
                    return Err(StyleError::InvalidValue);
                }
                match times {
                    0 => t.duration = ms,
                    1 => t.delay = ms,
                    _ => return Err(StyleError::InvalidValue),
                }
                times += 1;
            } else if !easing {
                easing = true;
                if let Some(spring) = spring_function(word) {
                    t.spring = Some(spring?);
                } else {
                    t.easing = timing_function(StyleValue::Str(word))?;
                }
            } else {
                return Err(StyleError::InvalidValue);
            }
        }
        tracks.push(t);
    }
    let mut covered = 0;
    for t in tracks.iter_mut().rev() {
        t.properties.0 &= !covered;
        covered |= t.properties.0;
    }
    tracks.retain(|t| t.properties.0 != 0);
    Ok(TransitionList {
        first: tracks.first().copied(),
        more: (tracks.len() > 1).then(|| Arc::from(&tracks[1..])),
    })
}

/// `transitionProperty`: CSS property names, mapped to the groups that
/// transition natively.
pub(crate) fn transition_properties(s: &str) -> Option<TransitionProps> {
    let mut bits = 0;
    for name in s.split(',').map(str::trim) {
        bits |= match name {
            "all" => TransitionProps::ALL,
            "none" => 0,
            "color"
            | "colors"
            | "background-color"
            | "backgroundColor"
            | "border-color"
            | "borderColor"
            | "text-decoration-color"
            | "fill"
            | "stroke"
            | "--tw-gradient-from"
            | "--tw-gradient-via"
            | "--tw-gradient-to" => TransitionProps::COLORS,
            "opacity" => TransitionProps::OPACITY,
            "transform" | "translate" | "scale" | "rotate" => TransitionProps::TRANSFORM,
            "box-shadow" | "boxShadow" | "shadow" => TransitionProps::SHADOW,
            "border-radius" | "borderRadius" | "border-width" | "borderWidth" => {
                TransitionProps::SHAPE
            }
            "filter" => TransitionProps::FILTER,
            "clip-path" | "clipPath" => TransitionProps::CLIP_PATH,
            "mask-image" | "maskImage" | "-webkit-mask-image" | "mask" => TransitionProps::MASK,
            // Properties that do not animate natively.
            "outline" | "outline-color" | "outline-width" | "outline-offset"
            | "backdrop-filter" | "display" | "visibility" | "content-visibility" | "overlay"
            | "pointer-events" => 0,
            _ => return None,
        };
    }
    Some(TransitionProps(bits))
}

fn grid_value<T>(
    v: StyleValue<'_>,
    parse: impl Fn(&str) -> Option<Vec<T>>,
) -> Result<Vec<T>, StyleError> {
    match keyword(v)? {
        None => Ok(Vec::new()),
        Some(s) => parse(s).ok_or(StyleError::InvalidValue),
    }
}

fn grid_template(v: StyleValue<'_>) -> Result<grid::Template, StyleError> {
    match keyword(v)? {
        None => Ok((Vec::new(), Vec::new())),
        Some(s) => grid::template(s).ok_or(StyleError::InvalidValue),
    }
}

fn grid_placement(v: StyleValue<'_>) -> Result<taffy::GridPlacement<String>, StyleError> {
    match v {
        StyleValue::Null => Ok(taffy::GridPlacement::Auto),
        StyleValue::Number(n) => line_index(n),
        StyleValue::Str(s) => grid::placement(s).ok_or(StyleError::InvalidValue),
    }
}

/// CSS's `aspect-ratio`: `16 / 9`, `1.5`, `auto` (none).
fn aspect_ratio(s: &str) -> Result<Option<f32>, StyleError> {
    let s = s.trim();
    if s == "auto" {
        return Ok(None);
    }
    let ratio = match s.split_once('/') {
        Some((w, h)) => css::number(w.trim())
            .zip(css::number(h.trim()))
            .map(|(w, h)| w / h),
        None => css::number(s),
    };
    match ratio {
        Some(r) if r.is_finite() && r > 0.0 => Ok(Some(r)),
        _ => Err(StyleError::InvalidValue),
    }
}

/// A grid line by its number (CSS has no line 0).
fn line_index(n: f32) -> Result<taffy::GridPlacement<String>, StyleError> {
    match n as i16 {
        0 => Err(StyleError::InvalidValue),
        n => Ok(grid::line_number(n)),
    }
}

fn grid_line(v: StyleValue<'_>) -> Result<taffy::Line<taffy::GridPlacement<String>>, StyleError> {
    match v {
        StyleValue::Null => Ok(taffy::Line {
            start: taffy::GridPlacement::Auto,
            end: taffy::GridPlacement::Auto,
        }),
        StyleValue::Number(n) => Ok(grid::line_from(line_index(n)?)),
        StyleValue::Str(s) => grid::line(s).ok_or(StyleError::InvalidValue),
    }
}

impl StyleKey {
    /// Parses `value` for this property: what [`Style::apply_value`] sets.
    /// Only a TSX style's values (and class strings, once) come here.
    pub fn parse_value(self, value: StyleValue<'_>) -> Result<PropertyValue, StyleError> {
        if let StyleValue::Str(s) = value {
            if css::is_current_color(s) && (current_bits(self).is_some() || self == StyleKey::Color)
            {
                return Ok(PropertyValue::CurrentColor);
            }
            if defers_current_color(self) && css::mentions_current_color(s) {
                // Checked now with a stand-in color, parsed again with the
                // node's once the style is in place.
                let probe = css::with_current_color(s, Color::BLACK);
                let probe = self.parse_inner(StyleValue::Str(&probe))?;
                return Ok(PropertyValue::Deferred(s.into(), Box::new(probe)));
            }
        }
        match value {
            StyleValue::Null => Ok(PropertyValue::Default),
            value => self.parse_inner(value),
        }
    }

    /// `n` as this property's value, as a number in a TSX style is
    /// (points for lengths, a multiple for `lineHeight`).
    pub fn number_value(self, n: f32) -> Result<PropertyValue, StyleError> {
        self.parse_inner(StyleValue::Number(n))
    }

    /// `length` as this property's value: points, a fraction of the
    /// containing block or `auto`, where the property takes them.
    pub fn length_value(
        self,
        length: crate::geometry::Length,
    ) -> Result<PropertyValue, StyleError> {
        use StyleKey as K;

        use crate::geometry::Length;
        let len = match length {
            Length::Definite(DefiniteLength::Absolute(a)) => Len::Px(a.to_points(REM_SIZE).0),
            Length::Definite(DefiniteLength::Fraction(f)) => Len::Pct(f.0),
            Length::Auto => Len::Auto,
        };
        Ok(match (self, len) {
            (K::FlexBasis | K::Width | K::Height, len) => PropertyValue::Dimension(len.dim()),
            (
                K::MinWidth
                | K::MinHeight
                | K::MaxWidth
                | K::MaxHeight
                | K::Top
                | K::Right
                | K::Bottom
                | K::Left
                | K::Margin
                | K::MarginHorizontal
                | K::MarginVertical
                | K::MarginTop
                | K::MarginRight
                | K::MarginBottom
                | K::MarginLeft,
                len,
            ) => PropertyValue::Lpa(len.lpa()),
            (
                K::Padding
                | K::PaddingHorizontal
                | K::PaddingVertical
                | K::PaddingTop
                | K::PaddingRight
                | K::PaddingBottom
                | K::PaddingLeft
                | K::Gap
                | K::RowGap
                | K::ColumnGap,
                len,
            ) => PropertyValue::Lp(len.lp()?),
            (K::MarginStart | K::MarginEnd | K::Start | K::End, len) => {
                PropertyValue::OptLpa(Some(len.lpa()))
            }
            (K::PaddingStart | K::PaddingEnd, len) => PropertyValue::OptLp(Some(len.lp()?)),
            (K::LineHeight, Len::Px(n)) => PropertyValue::LineHeight(LineHeight::Points(px(n))),
            (K::LineHeight, Len::Pct(f)) => PropertyValue::LineHeight(LineHeight::Em(f)),
            (K::FontSize, Len::Px(n)) => PropertyValue::FontSize(Some(px(n)), None),
            (K::FontSize, Len::Pct(f)) if f >= 0.0 => {
                PropertyValue::FontSize(None, Some(OrderedFloat(f)))
            }
            (key, Len::Px(n)) => key.number_value(n)?,
            _ => return Err(StyleError::InvalidValue),
        })
    }

    /// The value `null` gives the property.
    fn default_value(self) -> PropertyValue {
        self.parse_inner(StyleValue::Null)
            .expect("every property takes null")
    }

    fn parse_inner(self, value: StyleValue<'_>) -> Result<PropertyValue, StyleError> {
        use StyleKey as K;
        let of = OrderedFloat;
        Ok(match self {
            // Layout
            K::Display => PropertyValue::Display(match keyword(value)? {
                None | Some("flex") => Display::Flex,
                Some("grid") => Display::Grid,
                Some("block") => Display::Block,
                Some("flow-root") => Display::FlowRoot,
                Some("none") => Display::None,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::BoxSizing => PropertyValue::BoxSizing(match keyword(value)? {
                None | Some("border-box") => taffy::BoxSizing::BorderBox,
                Some("content-box") => taffy::BoxSizing::ContentBox,
                _ => return Err(StyleError::InvalidValue),
            }),
            K::Position => {
                let (position, fixed, sticky) = match keyword(value)? {
                    None | Some("relative") => (Position::Relative, false, false),
                    Some("absolute") => (Position::Absolute, false, false),
                    Some("fixed") => (Position::Fixed, true, false),
                    Some("static") => (Position::Static, false, false),
                    Some("sticky") => (Position::Relative, false, true),
                    Some(_) => return Err(StyleError::InvalidValue),
                };
                PropertyValue::Position(position, fixed, sticky)
            }
            K::FlexDirection => PropertyValue::FlexDirection(match keyword(value)? {
                None | Some("column") => FlexDirection::Column,
                Some("row") => FlexDirection::Row,
                Some("column-reverse") => FlexDirection::ColumnReverse,
                Some("row-reverse") => FlexDirection::RowReverse,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::FlexWrap => PropertyValue::FlexWrap(match keyword(value)? {
                None | Some("nowrap") => FlexWrap::NoWrap,
                Some("wrap") => FlexWrap::Wrap,
                Some("wrap-reverse") => FlexWrap::WrapReverse,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::Flex => {
                // CSS's shorthand. Unset: the defaults (React Native's
                // `flexShrink: 0`).
                let (grow, shrink, basis) = match value {
                    StyleValue::Null => (0.0, 0.0, Dimension::auto()),
                    StyleValue::Number(n) if n >= 0.0 => (n, 1.0, Dimension::length(0.0)),
                    StyleValue::Number(_) => return Err(StyleError::InvalidValue),
                    StyleValue::Str(s) => {
                        let (grow, shrink, basis) = css::flex(s).ok_or(StyleError::InvalidValue)?;
                        let basis = match basis.map(|b| (b, css::length_or_percent(b))) {
                            None => Dimension::length(0.0),
                            // A CSS length (`30px`, `2rem`) or a percentage.
                            Some((_, Some(DefiniteLength::Absolute(a)))) => {
                                Dimension::length(a.to_points(crate::geometry::REM_SIZE).0)
                            }
                            Some((_, Some(DefiniteLength::Fraction(f)))) => Dimension::percent(f.0),
                            // `auto`, `min-content`, ...
                            Some((b, None)) => dimension(StyleValue::Str(b))?,
                        };
                        (grow, shrink, basis)
                    }
                };
                PropertyValue::Flex(of(grow), of(shrink), basis)
            }
            K::FlexGrow | K::FlexShrink => {
                // Negative factors are no CSS, as in the `flex` shorthand.
                let factor = number(value, 0.0)?;
                if factor.is_nan() || factor < 0.0 {
                    return Err(StyleError::InvalidValue);
                }
                PropertyValue::Number(of(factor))
            }
            K::ZIndex => PropertyValue::Number(of(number(value, 0.0)?)),
            K::Opacity => PropertyValue::Number(of(number(value, 1.0)?.clamp(0.0, 1.0))),
            K::FlexBasis | K::Width | K::Height => PropertyValue::Dimension(dimension(value)?),
            K::JustifyContent | K::AlignContent => {
                PropertyValue::AlignContent(align_content(value)?)
            }
            K::AlignItems | K::JustifyItems => PropertyValue::AlignItems(align_items(value)?),
            K::AlignSelf | K::JustifySelf => PropertyValue::AlignItems(match value {
                StyleValue::Str("auto") => None,
                v => align_items(v)?,
            }),
            K::MinWidth | K::MinHeight => PropertyValue::Lpa(min_len(value)?),
            K::MaxWidth | K::MaxHeight => PropertyValue::Lpa(Len::parse(value)?.size()?.lpa()),
            K::Top | K::Right | K::Bottom | K::Left => PropertyValue::Lpa(Len::parse(value)?.lpa()),
            K::AspectRatio => PropertyValue::OptNumber(match value {
                StyleValue::Str(s) => aspect_ratio(s)?.map(of),
                v => match opt_number(v)? {
                    Some(r) if r.is_finite() && r > 0.0 => Some(of(r)),
                    Some(_) => return Err(StyleError::InvalidValue),
                    None => None,
                },
            }),
            K::Margin
            | K::MarginHorizontal
            | K::MarginVertical
            | K::MarginTop
            | K::MarginRight
            | K::MarginBottom
            | K::MarginLeft => match margin_edge(value)? {
                (_, Some(var)) => PropertyValue::EnvLength(env_points(value), var),
                (v, None) => PropertyValue::Lpa(v),
            },
            K::Padding
            | K::PaddingHorizontal
            | K::PaddingVertical
            | K::PaddingTop
            | K::PaddingRight
            | K::PaddingBottom
            | K::PaddingLeft => match padding_edge(value)? {
                (_, Some(var)) => PropertyValue::EnvLength(env_points(value), var),
                (v, None) => PropertyValue::Lp(v),
            },
            K::Gap | K::RowGap | K::ColumnGap => PropertyValue::Lp(lp_or_zero(value)?),
            K::BorderWidth
            | K::BorderTopWidth
            | K::BorderRightWidth
            | K::BorderBottomWidth
            | K::BorderLeftWidth => PropertyValue::Points(px(number(value, 0.0)?.max(0.0))),
            K::VerticalAlign => PropertyValue::VerticalAlign(match value {
                StyleValue::Null => VerticalAlign::Baseline,
                StyleValue::Number(n) if n.is_finite() => VerticalAlign::Length(px(n)),
                StyleValue::Number(_) => return Err(StyleError::InvalidValue),
                StyleValue::Str(s) => match VerticalAlign::parse(s) {
                    Some(align) => align,
                    None => match css::length_or_percent(s).ok_or(StyleError::InvalidValue)? {
                        DefiniteLength::Absolute(a) => VerticalAlign::Length(a.to_points(REM_SIZE)),
                        DefiniteLength::Fraction(f) => VerticalAlign::Percent(f),
                    },
                },
            }),
            K::Direction => PropertyValue::OptBool(match keyword(value)? {
                None | Some("inherit") => None,
                Some("ltr") => Some(false),
                Some("rtl") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::MarginStart | K::MarginEnd | K::Start | K::End => {
                PropertyValue::OptLpa(opt_lpa(value)?)
            }
            K::PaddingStart | K::PaddingEnd => PropertyValue::OptLp(opt_lp(value)?),
            K::BorderStartWidth | K::BorderEndWidth => {
                PropertyValue::OptPoints(opt_points(value)?.map(|w| w.max(Points::ZERO)))
            }
            K::BorderStartColor
            | K::BorderEndColor
            | K::BackgroundColor
            | K::BorderColor
            | K::BorderTopColor
            | K::BorderRightColor
            | K::BorderBottomColor
            | K::BorderLeftColor
            | K::TintColor
            | K::AccentColor
            | K::GlassTintColor
            | K::OutlineColor
            | K::Color
            | K::TextDecorationColor
            | K::PlaceholderColor
            | K::SelectionColor
            | K::CaretColor => PropertyValue::Color(color(value)?),
            K::BorderTopStartRadius
            | K::BorderTopEndRadius
            | K::BorderBottomEndRadius
            | K::BorderBottomStartRadius
            | K::BorderTopLeftRadius
            | K::BorderTopRightRadius
            | K::BorderBottomRightRadius
            | K::BorderBottomLeftRadius => PropertyValue::OptPoints(opt_points(value)?),
            K::FontSize => {
                let (points, em) = font_size(value)?;
                PropertyValue::FontSize(points, em.map(of))
            }
            K::BorderRadius => PropertyValue::Points(px(number(value, 0.0)?)),
            K::BorderStyle | K::OutlineStyle => {
                // `none` (and `hidden`) draws and lays out no line whatever
                // the width, set before or after it (CSS).
                let (style, hidden) = match keyword(value)? {
                    None | Some("solid") => (BorderStyle::Solid, false),
                    Some("dashed") => (BorderStyle::Dashed, false),
                    Some("dotted") => (BorderStyle::Dotted, false),
                    Some("none") | Some("hidden") => (BorderStyle::Solid, true),
                    Some(_) => return Err(StyleError::InvalidValue),
                };
                PropertyValue::BorderStyle(style, hidden)
            }
            K::BorderCurve => PropertyValue::Bool(match keyword(value)? {
                None | Some("circular") => false,
                Some("continuous") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::BackfaceVisibility | K::Overflow => PropertyValue::Bool(match keyword(value)? {
                None | Some("visible") => false,
                Some("hidden") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::BackgroundClip => PropertyValue::Bool(match keyword(value)? {
                None | Some("border-box") => false,
                Some("text") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::Visibility => PropertyValue::Bool(match keyword(value)? {
                None | Some("visible") => false,
                Some("hidden") | Some("collapse") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::ObjectFit => PropertyValue::ObjectFit(match keyword(value)? {
                None => None,
                Some("fill") => Some(crate::ResizeMode::Stretch),
                Some("contain") => Some(crate::ResizeMode::Contain),
                Some("cover") => Some(crate::ResizeMode::Cover),
                Some("none") => Some(crate::ResizeMode::Center),
                Some("scale-down") => Some(crate::ResizeMode::ScaleDown),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::ImageRendering => PropertyValue::Bool(match keyword(value)? {
                None | Some("auto") => false,
                Some("pixelated") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::ObjectPosition => PropertyValue::ObjectPosition(match keyword(value)? {
                None => ObjectPosition::CENTER,
                Some(s) => ObjectPosition::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::Transform => transform_value(value, crate::transform::parse_css, None)?,
            K::Translate => transform_value(
                value,
                crate::transform::parse_translate,
                Some(TransformKind::TranslateX),
            )?,
            K::Rotate => transform_value(
                value,
                crate::transform::parse_rotate,
                Some(TransformKind::Rotate),
            )?,
            K::Scale => transform_value(
                value,
                crate::transform::parse_scale,
                Some(TransformKind::Scale),
            )?,
            K::TransformOrigin => PropertyValue::TransformOrigin(match keyword(value)? {
                None => TransformOrigin::CENTER,
                Some(s) => TransformOrigin::parse(s).ok_or(StyleError::InvalidValue)?,
            }),

            // Text
            K::Fill | K::Stroke => PropertyValue::Paint(svg_paint(value)?),
            K::StrokeWidth => PropertyValue::OptPoints(match value {
                StyleValue::Null => None,
                StyleValue::Number(n) if n >= 0.0 => Some(px(n)),
                StyleValue::Str(s) => match css::length(s) {
                    Some(n) if n >= 0.0 => Some(px(n)),
                    _ => return Err(StyleError::InvalidValue),
                },
                StyleValue::Number(_) => return Err(StyleError::InvalidValue),
            }),
            K::StrokeDasharray => PropertyValue::Dashes(dasharray(value)?),
            K::FontWeight => PropertyValue::FontWeight(font_weight(value)?),
            K::LineHeight => PropertyValue::LineHeight(line_height(value)?),
            K::FontFamily => {
                PropertyValue::FontFamily(keyword(value)?.map(|name| FontFamily::new(name.trim())))
            }
            K::FontStyle => PropertyValue::OptBool(match keyword(value)? {
                None => None,
                Some("normal") => Some(false),
                Some("italic") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::LetterSpacing => {
                let (points, em) = match value {
                    StyleValue::Str(s) if s.ends_with("em") && !s.ends_with("rem") => {
                        let n = css::number(&s[..s.len() - 2]).ok_or(StyleError::InvalidValue)?;
                        (None, Some(of(n)))
                    }
                    StyleValue::Str(s) => (
                        Some(px(css::length(s).ok_or(StyleError::InvalidValue)?)),
                        None,
                    ),
                    v => (opt_points(v)?, None),
                };
                PropertyValue::LetterSpacing(points, em)
            }
            K::TextIndent => {
                let (points, em) = match value {
                    StyleValue::Str(s) if s.ends_with("em") && !s.ends_with("rem") => {
                        let n = css::number(&s[..s.len() - 2]).ok_or(StyleError::InvalidValue)?;
                        (None, Some(of(n)))
                    }
                    StyleValue::Str(s) => (
                        Some(px(css::length(s).ok_or(StyleError::InvalidValue)?)),
                        None,
                    ),
                    v => (opt_points(v)?, None),
                };
                PropertyValue::TextIndent(points, em)
            }
            K::TextDecorationLine => PropertyValue::TextDecoration(match keyword(value)? {
                None => None,
                Some(words) => {
                    let mut d = TextDecoration::default();
                    for word in words.split_whitespace() {
                        match word {
                            "none" => {}
                            "underline" => d.underline = true,
                            "line-through" => d.line_through = true,
                            _ => return Err(StyleError::InvalidValue),
                        }
                    }
                    Some(d)
                }
            }),
            K::WritingDirection => PropertyValue::OptBool(match keyword(value)? {
                None | Some("auto") => None,
                Some("ltr") => Some(false),
                Some("rtl") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::FontFeatureSettings => PropertyValue::FontFeatureSettings(match keyword(value)? {
                None => None,
                Some(s) => Some(FontFeatureSettings::parse(s).ok_or(StyleError::InvalidValue)?),
            }),
            K::FontVariationSettings => {
                PropertyValue::FontVariationSettings(match keyword(value)? {
                    None => None,
                    Some(s) => {
                        Some(FontVariationSettings::parse(s).ok_or(StyleError::InvalidValue)?)
                    }
                })
            }
            K::FontVariant => PropertyValue::FontVariant(match keyword(value)? {
                None => None,
                Some(s) => Some(FontVariant::parse(s).ok_or(StyleError::InvalidValue)?),
            }),
            K::TextShadow => {
                let layers = match keyword(value)? {
                    None => Vec::new(),
                    Some(s) => crate::css::text_shadows(s).ok_or(StyleError::InvalidValue)?,
                };
                // One text shadow natively: the widest layer stands for all,
                // as the classes' does.
                PropertyValue::TextShadow(
                    layers
                        .into_iter()
                        .max_by(|a, b| a.0.radius.0.total_cmp(&b.0.radius.0)),
                )
            }
            K::NumberOfLines => PropertyValue::NumberOfLines(match value {
                StyleValue::Null => None,
                StyleValue::Number(n) if n >= 0.0 => Some(n as u32),
                _ => return Err(StyleError::InvalidValue),
            }),
            K::TextOverflow => PropertyValue::TextOverflow(match keyword(value)? {
                None => None,
                Some("ellipsis") => Some(EllipsizeMode::Tail),
                Some("clip") => Some(EllipsizeMode::Clip),
                Some("ellipsis-start") => Some(EllipsizeMode::Head),
                Some("ellipsis-middle") => Some(EllipsizeMode::Middle),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::UserSelect => PropertyValue::OptBool(match keyword(value)? {
                None | Some("auto") => None,
                Some("none") => Some(false),
                Some("text") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::PointerEvents => {
                use crate::props::PointerEvents as P;
                PropertyValue::PointerEvents(match keyword(value)? {
                    None => None,
                    Some("auto") => Some(P::Auto),
                    Some("none") => Some(P::None),
                    Some("box-none") => Some(P::BoxNone),
                    Some("box-only") => Some(P::BoxOnly),
                    Some(_) => return Err(StyleError::InvalidValue),
                })
            }
            K::TextAlignVertical => PropertyValue::AlignVertical(match keyword(value)? {
                None => None,
                Some("auto" | "top") => Some(percentage(0.0)),
                Some("center") => Some(percentage(0.5)),
                Some("bottom") => Some(percentage(1.0)),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::TextTransform => PropertyValue::TextTransform(match keyword(value)? {
                None => None,
                Some("none") => Some(TextTransform::None),
                Some("uppercase") => Some(TextTransform::Uppercase),
                Some("lowercase") => Some(TextTransform::Lowercase),
                Some("capitalize") => Some(TextTransform::Capitalize),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::TextAlign => {
                // `left` and `right` keep their sides right to left, as in
                // CSS; `start` and `end` are left and right there.
                let (align, physical) = match keyword(value)? {
                    None => (None, false),
                    Some("auto") => (Some(TextAlign::Auto), false),
                    Some("left") => (Some(TextAlign::Left), true),
                    Some("center") => (Some(TextAlign::Center), false),
                    Some("right") => (Some(TextAlign::Right), true),
                    Some("justify") => (Some(TextAlign::Justify), false),
                    Some("start") => (Some(TextAlign::Left), false),
                    Some("end") => (Some(TextAlign::Right), false),
                    Some(_) => return Err(StyleError::InvalidValue),
                };
                PropertyValue::TextAlign(align, physical)
            }

            // Effects
            K::BoxShadow => PropertyValue::Shadows(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::shadow_layers(s)
                    .ok_or(StyleError::InvalidValue)?
                    .into(),
            }),
            K::BackgroundImage => PropertyValue::Gradients(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::gradients(s).ok_or(StyleError::InvalidValue)?.into(),
            }),
            K::MaskImage => PropertyValue::Gradients(match keyword(value)? {
                None | Some("none") => Rc::from([]),
                Some(s) => css::gradients(s).ok_or(StyleError::InvalidValue)?.into(),
            }),
            K::ClipPath => PropertyValue::ClipPath(match keyword(value)? {
                None | Some("none") => None,
                Some(s) => Some(css::clip_path(s).ok_or(StyleError::InvalidValue)?),
            }),
            K::Filter => PropertyValue::Filters(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::filter_list(s).ok_or(StyleError::InvalidValue)?.into(),
            }),
            K::BackdropFilter => PropertyValue::Filters(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::filters(s)
                    .ok_or(StyleError::InvalidValue)?
                    .into_iter()
                    .map(|f| (f, true))
                    .collect(),
            }),
            K::GlassContainerSpacing => PropertyValue::Points(px(number(value, 0.0)?.max(0.0))),
            K::GlassEffect => PropertyValue::GlassEffect(match keyword(value)? {
                None => crate::Glass::default(),
                Some(s) => crate::Glass::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::MixBlendMode => PropertyValue::BlendMode(match keyword(value)? {
                None => BlendMode::Normal,
                Some(s) => BlendMode::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::OutlineWidth => PropertyValue::Points(px(length_value(value, 0.0)?.max(0.0))),
            K::OutlineOffset => PropertyValue::Points(px(length_value(value, 0.0)?)),
            K::Cursor => PropertyValue::Cursor(match keyword(value)? {
                None => Cursor::Auto,
                Some(s) => Cursor::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::Transition => PropertyValue::Transitions(Rc::new(match keyword(value)? {
                Some(value) => transitions(value)?,
                None => TransitionList::default(),
            })),
            K::TransitionProperty => PropertyValue::TransitionProps(match keyword(value)? {
                None => TransitionProps(TransitionProps::ALL),
                Some(s) => transition_properties(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::TransitionDuration
            | K::TransitionDelay
            | K::AnimationDuration
            | K::AnimationDelay => PropertyValue::Ms(of(duration(value)?)),
            K::TransitionTimingFunction => match keyword(value)?.and_then(spring_function) {
                Some(spring) => PropertyValue::Spring(spring?),
                None => PropertyValue::Easing(timing_function(value)?.map(of)),
            },
            K::AnimationTimingFunction => PropertyValue::Easing(timing_function(value)?.map(of)),
            K::AnimationName => PropertyValue::Keyframes(match keyword(value)? {
                None | Some("none") => None,
                Some("spin") => Some(Keyframes::Spin),
                Some("ping") => Some(Keyframes::Ping),
                Some("pulse") => Some(Keyframes::Pulse),
                Some("bounce") => Some(Keyframes::Bounce),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::AnimationIterationCount => PropertyValue::Iterations(match value {
                StyleValue::Str("infinite") | StyleValue::Null => None,
                v => Some(number(v, 1.0)?.max(0.0) as u32),
            }),
            K::AnimationFrameRate => {
                PropertyValue::OptNumber(frame_rate(opt_number(value)?).map(of))
            }
            K::TextDecorationStyle => PropertyValue::DecorationStyle(match keyword(value)? {
                None => None,
                Some("solid") => Some(DecorationStyle::Solid),
                Some("double") => Some(DecorationStyle::Double),
                Some("dotted") => Some(DecorationStyle::Dotted),
                Some("dashed") => Some(DecorationStyle::Dashed),
                Some("wavy") => Some(DecorationStyle::Wavy),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::FontSmoothing => PropertyValue::FontSmoothing(match keyword(value)? {
                None => None,
                Some("auto") => Some(FontSmoothing::Auto),
                Some("antialiased") => Some(FontSmoothing::Antialiased),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::TextDecorationThickness => PropertyValue::OptPoints(match value {
                StyleValue::Null | StyleValue::Str("auto") | StyleValue::Str("from-font") => None,
                v => Some(px(length_value(v, 1.0)?.max(0.0))),
            }),
            K::TextUnderlineOffset => PropertyValue::OptPoints(match value {
                StyleValue::Null | StyleValue::Str("auto") => None,
                v => Some(px(length_value(v, 0.0)?)),
            }),

            // Grid
            K::GridTemplateColumns | K::GridTemplateRows => {
                PropertyValue::GridTemplate(GridTemplateValue(Rc::new(grid_template(value)?)))
            }
            K::GridAutoColumns | K::GridAutoRows => {
                PropertyValue::GridTracks(grid_value(value, grid::auto_tracks)?.into())
            }
            K::GridAutoFlow => PropertyValue::GridAutoFlow(match keyword(value)? {
                None => taffy::GridAutoFlow::Row,
                Some(s) => grid::auto_flow(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::GridColumn | K::GridRow => PropertyValue::GridLine(grid_line(value)?),
            K::GridColumnStart | K::GridColumnEnd | K::GridRowStart | K::GridRowEnd => {
                PropertyValue::GridPlacement(grid_placement(value)?)
            }
        })
    }
}

/// A transform property's value: CSS's syntax as `parse` reads it, a
/// number as one `number` step, `null` as none.
fn transform_value(
    value: StyleValue<'_>,
    parse: fn(&str) -> Option<Vec<crate::TransformOp>>,
    number: Option<TransformKind>,
) -> Result<PropertyValue, StyleError> {
    let ops = match value {
        StyleValue::Null => Vec::new(),
        StyleValue::Number(n) => {
            let kind = number.ok_or(StyleError::InvalidValue)?;
            vec![crate::TransformOp { kind, value: n }]
        }
        StyleValue::Str(s) => parse(s).ok_or(StyleError::InvalidValue)?,
    };
    Ok(PropertyValue::Transform(
        ops.iter().map(|op| (op.kind, op.value, None)).collect(),
    ))
}

/// `lineHeight`: a number is points (React Native); strings, which
/// classes write, are a multiple of the font size (`"1.5"`), a multiple
/// of the element's own font size (`"1.5em"`, `"150%"`), points
/// (`"20px"`) or the font's own (`"normal"`).
/// `fontSize`: points (a number or a length), or ems / a percentage of
/// the inherited font size.
fn font_size(value: StyleValue<'_>) -> Result<(Option<Points>, Option<f32>), StyleError> {
    Ok(match value {
        StyleValue::Str(s) if s.ends_with('%') || (s.ends_with("em") && !s.ends_with("rem")) => {
            let n = if let Some(n) = s.strip_suffix('%') {
                css::number(n).map(|n| n / 100.0)
            } else {
                css::number(&s[..s.len() - 2])
            }
            .filter(|n| *n >= 0.0)
            .ok_or(StyleError::InvalidValue)?;
            (None, Some(n))
        }
        StyleValue::Str(s) => (
            Some(px(css::length(s).ok_or(StyleError::InvalidValue)?)),
            None,
        ),
        v => (opt_points(v)?, None),
    })
}

fn line_height(value: StyleValue<'_>) -> Result<LineHeight, StyleError> {
    Ok(match value {
        StyleValue::Null | StyleValue::Str("normal") => LineHeight::Normal,
        StyleValue::Number(n) => LineHeight::Points(px(n)),
        StyleValue::Str(s)
            if ["px", "pt", "rem"]
                .iter()
                .any(|unit| css::strip_unit(s, unit).is_some()) =>
        {
            LineHeight::Points(px(css::length(s).ok_or(StyleError::InvalidValue)?))
        }
        StyleValue::Str(s) if s.ends_with('%') || css::strip_unit(s, "em").is_some() => {
            let n = if let Some(n) = s.strip_suffix('%') {
                css::number(n).map(|n| n / 100.0)
            } else {
                css::number(css::strip_unit(s, "em").unwrap_or(s))
            }
            .filter(|n| *n >= 0.0)
            .ok_or(StyleError::InvalidValue)?;
            LineHeight::Em(n)
        }
        StyleValue::Str(s) => LineHeight::Multiple(
            css::number(s)
                .filter(|n| *n >= 0.0)
                .ok_or(StyleError::InvalidValue)?,
        ),
    })
}

impl Style {
    /// Gives the shadow layers a style wrote without a color the node's
    /// text color, `current` (CSS's `currentColor`).
    pub(crate) fn apply_current_color(&mut self, current: Color) {
        if !self.pending.current_values.is_empty() {
            // Taken out while they apply: setting a key drops its entry.
            // Preserve `current_colors` and logical-vs-physical declaration
            // order recorded when the deferred values were originally applied.
            let current_colors = self.pending.current_colors;
            let overrides = self.pending.logical_overrides;
            let values = std::mem::take(&mut self.pending.current_values);
            for (key, value) in &values {
                let value = css::with_current_color(value, current);
                let _ = self.set_key(*key, StyleValue::Str(&value));
            }
            self.pending.current_values = values;
            self.pending.current_colors = current_colors;
            self.pending.logical_overrides = overrides;
        }
        let mask = self.pending.current_drop_shadows;
        if mask != 0 {
            self.edit_effects(|e| {
                for (i, filter) in e.filters.iter_mut().enumerate().take(64) {
                    if mask & 1 << i != 0
                        && let Filter::DropShadow { color, .. } = filter
                    {
                        *color = current;
                    }
                }
            });
        }
        let mask = self.pending.current_shadows;
        if mask != 0 {
            self.edit_effects(|e| {
                for (i, layer) in e.box_shadows.iter_mut().enumerate().take(64) {
                    if mask & 1 << i != 0 {
                        layer.color = current;
                    }
                }
            });
        }
        if self.pending.current_text_shadow {
            self.text.shadow_color = Some(current);
        }
        let colors = self.pending.current_colors;
        for (bit, key) in CURRENT_KEYS.iter().enumerate() {
            if colors & 1 << bit != 0 {
                self.put_color(*key, current);
            }
        }
    }

    /// What the style says of the node's own props: `numberOfLines`,
    /// `textOverflow`, `userSelect` and `pointerEvents`, into `props`.
    pub(crate) fn node_props(&self, props: &mut crate::tailwind::ClassProps) {
        let p = &self.pending;
        props.number_of_lines = p.number_of_lines;
        props.ellipsize = p.text_overflow;
        props.selectable = p.user_select;
        props.pointer_events = p.pointer_events;
    }

    /// `objectFit` (the `object-*` classes set it too): how an image or a
    /// video fits its box; `None` leaves the element's default.
    pub fn object_fit(&self) -> Option<crate::ResizeMode> {
        self.pending.object_fit
    }

    /// Sets transform property `property` to `steps` in its place in the
    /// transform list, the other properties' steps around it; a step with
    /// an animated value is bound to it.
    pub fn set_transform(
        &mut self,
        property: TransformProperty,
        steps: &[(TransformKind, f32, Option<crate::animation::NodeId>)],
    ) -> Result<(), StyleError> {
        use crate::animation::AnimationProp;
        let part = property as usize;
        let counts = self.pending.transform_counts;
        let start: usize = counts[..part].iter().map(|&c| usize::from(c)).sum();
        let old = usize::from(counts[part]);
        let ops = self.view.transform.ops();
        if ops.len() - old + steps.len() > crate::MAX_TRANSFORMS {
            return Err(StyleError::InvalidValue);
        }
        let mut list = Transform::IDENTITY;
        let kept = ops[..start].iter().map(|op| (op.kind, op.value));
        let after = ops[start + old..].iter().map(|op| (op.kind, op.value));
        for (kind, value) in kept
            .chain(steps.iter().map(|&(kind, value, _)| (kind, value)))
            .chain(after)
        {
            let _ = list.push(kind, value);
        }
        self.view.transform = list;
        // The bindings of the steps after it move with them.
        let moved = steps.len() as isize - old as isize;
        self.animated.retain_mut(|(prop, _)| match prop {
            AnimationProp::Transform(i) if usize::from(*i) >= start + old => {
                *i = (*i as isize + moved) as u8;
                true
            }
            AnimationProp::Transform(i) => usize::from(*i) < start,
            _ => true,
        });
        for (k, &(_, _, node)) in steps.iter().enumerate() {
            if let Some(node) = node {
                self.animated
                    .push((AnimationProp::Transform((start + k) as u8), node));
            }
        }
        self.pending.transform_counts[part] = steps.len() as u8;
        Ok(())
    }

    /// Changes the effects lists (copying them if shared).
    pub fn edit_effects(&mut self, f: impl FnOnce(&mut Effects)) {
        let mut effects = self
            .view
            .effects
            .take()
            .map(|e| (*e).clone())
            .unwrap_or_default();
        f(&mut effects);
        self.view.effects = crate::effects::shared(effects);
    }

    /// Sets the box shadows (top layer first).
    pub fn set_box_shadows(&mut self, shadows: Vec<BoxShadow>) {
        self.edit_effects(|e| e.box_shadows = shadows);
    }

    /// Sets the gradient backgrounds (top layer first).
    pub fn set_background_images(&mut self, images: Vec<Gradient>) {
        self.edit_effects(|e| e.background_images = images);
    }

    /// Sets the filters.
    pub fn set_filters(&mut self, filters: Vec<Filter>, backdrop: bool) {
        self.edit_effects(|e| {
            if backdrop {
                e.backdrop_filters = filters;
            } else {
                e.filters = filters;
            }
        });
    }

    fn set_border_width(&mut self, sides: &[usize], w: Points) {
        for &side in sides {
            self.pending.border_widths[side] = w;
            if !self.pending.border_hidden {
                self.set_used_border_width(side, w);
            }
            match side {
                1 => self
                    .pending
                    .logical_overrides
                    .border_width
                    .override_side(false),
                3 => self
                    .pending
                    .logical_overrides
                    .border_width
                    .override_side(true),
                _ => {}
            }
        }
    }

    /// The width side `side` lays out and draws with.
    fn set_used_border_width(&mut self, side: usize, w: Points) {
        *self.view.borders.width_mut(side) = w;
        let v = LengthPercentage::length(w.0);
        let b = &mut self.layout.border;
        match side {
            0 => b.top = v,
            1 => b.right = v,
            2 => b.bottom = v,
            _ => b.left = v,
        }
    }

    fn set_logical_border_width(&mut self, i: usize, w: Option<Points>) {
        self.pending.logical_overrides.border_width.clear_slot(i);
        self.pending.border_logical[i] = w;
        if !self.pending.border_hidden {
            self.logical.border_width[i] = w;
        }
    }

    fn record_border_color_order(&mut self, key: StyleKey) {
        match key {
            StyleKey::BorderColor => self.pending.logical_overrides.border_color.override_both(),
            StyleKey::BorderRightColor => self
                .pending
                .logical_overrides
                .border_color
                .override_side(false),
            StyleKey::BorderLeftColor => self
                .pending
                .logical_overrides
                .border_color
                .override_side(true),
            StyleKey::BorderStartColor => self.pending.logical_overrides.border_color.clear_slot(0),
            StyleKey::BorderEndColor => self.pending.logical_overrides.border_color.clear_slot(1),
            _ => {}
        }
    }

    fn set_border_color(&mut self, sides: &[usize], c: Option<Color>) {
        let c = c.unwrap_or(Color::BLACK);
        for &side in sides {
            self.view.borders.colors[side] = c;
            match side {
                1 => self
                    .pending
                    .logical_overrides
                    .border_color
                    .override_side(false),
                3 => self
                    .pending
                    .logical_overrides
                    .border_color
                    .override_side(true),
                _ => {}
            }
        }
    }

    /// Sets color property `key` (`borderColor`, `outlineColor`) to `color`;
    /// other keys are left as they are.
    pub(crate) fn set_color(&mut self, key: StyleKey, color: Color) {
        if let Some(bits) = current_bits(key) {
            self.pending.current_colors &= !bits;
        }
        self.record_border_color_order(key);
        self.put_color(key, color);
    }

    /// [`Style::set_color`], leaving what `currentColor` fills alone.
    fn put_color(&mut self, key: StyleKey, color: Color) {
        match key {
            StyleKey::BorderColor => self.view.borders.colors = [color; 4],
            StyleKey::OutlineColor => self.view.outline.color = color,
            StyleKey::BackgroundColor => self.view.background_color = color,
            StyleKey::BorderTopColor => self.view.borders.colors[0] = color,
            StyleKey::BorderRightColor => self.view.borders.colors[1] = color,
            StyleKey::BorderBottomColor => self.view.borders.colors[2] = color,
            StyleKey::BorderLeftColor => self.view.borders.colors[3] = color,
            StyleKey::BorderStartColor => self.logical.border_color[0] = Some(color),
            StyleKey::BorderEndColor => self.logical.border_color[1] = Some(color),
            StyleKey::TextDecorationColor => self.text.decoration_color = Some(color),
            StyleKey::CaretColor => self.text.caret_color = Some(color),
            StyleKey::TintColor => self.view.tint_color = Some(color),
            _ => debug_assert!(false, "set_color({key:?})"),
        }
    }

    /// Sets one property using its React Native name.
    pub fn set(&mut self, key: &str, value: StyleValue<'_>) -> Result<(), StyleError> {
        self.set_key(
            StyleKey::parse(key).ok_or(StyleError::UnknownProperty)?,
            value,
        )
    }

    /// Sets one property.
    pub fn set_key(&mut self, key: StyleKey, value: StyleValue<'_>) -> Result<(), StyleError> {
        let value = key.parse_value(value)?;
        self.apply_value(key, &value)
    }

    /// Sets property `key` to `value`, parsed before ([`StyleKey::parse_value`])
    /// or made typed (classes, Rust's styles). A value of another property's
    /// kind is rejected.
    pub fn apply_value(&mut self, key: StyleKey, value: &PropertyValue) -> Result<(), StyleError> {
        use PropertyValue as V;
        use StyleKey as K;
        if !self.pending.current_values.is_empty() {
            let longhands = key.longhands();
            self.pending
                .current_values
                .retain(|(k, _)| *k != key && !longhands.contains(k));
        }
        match value {
            V::Default => return self.apply_value(key, &key.default_value()),
            V::Deferred(text, probe) => {
                self.apply_value(key, probe)?;
                self.pending.current_values.push((key, text.clone()));
                return Ok(());
            }
            _ => {}
        }
        let current = matches!(value, V::CurrentColor);
        if let Some(bits) = current_bits(key) {
            // The last value wins: `currentColor` is filled in once the
            // style is in place, another value takes its place.
            if current {
                if key == K::BorderColor {
                    self.pending.current_colors =
                        (self.pending.current_colors & !BORDER_LOGICAL_BITS) | BORDER_PHYSICAL_BITS;
                } else {
                    self.pending.current_colors |= bits;
                }
                self.record_border_color_order(key);
                return Ok(());
            }
            self.pending.current_colors &= !bits;
        } else if current {
            if key != K::Color {
                return Err(StyleError::InvalidValue);
            }
            // CSS: `color: currentColor` is the inherited color.
            self.text.color = None;
            return Ok(());
        }
        let l = &mut self.layout;
        match (key, value) {
            // Layout
            (K::Display, V::Display(v)) => l.display = *v,
            (K::BoxSizing, V::BoxSizing(v)) => l.box_sizing = *v,
            (K::Position, V::Position(position, fixed, sticky)) => {
                l.position = *position;
                self.pending.fixed_position = *fixed;
                self.pending.sticky_position = *sticky;
            }
            (K::FlexDirection, V::FlexDirection(v)) => l.flex_direction = *v,
            (K::FlexWrap, V::FlexWrap(v)) => l.flex_wrap = *v,
            (K::Flex, V::Flex(grow, shrink, basis)) => {
                (l.flex_grow, l.flex_shrink, l.flex_basis) = (grow.0, shrink.0, *basis);
            }
            (K::FlexGrow, V::Number(n)) => l.flex_grow = n.0,
            (K::FlexShrink, V::Number(n)) => l.flex_shrink = n.0,
            (K::FlexBasis, V::Dimension(v)) => l.flex_basis = *v,
            (K::JustifyContent, V::AlignContent(v)) => l.justify_content = *v,
            (K::AlignItems, V::AlignItems(v)) => l.align_items = v.unwrap_or(AlignItems::STRETCH),
            (K::AlignSelf, V::AlignItems(v)) => l.align_self = *v,
            (K::AlignContent, V::AlignContent(v)) => l.align_content = *v,
            (K::Width, V::Dimension(v)) => l.size.width = *v,
            (K::Height, V::Dimension(v)) => l.size.height = *v,
            (K::MinWidth, V::Lpa(v)) => l.min_size.width = *v,
            (K::MinHeight, V::Lpa(v)) => l.min_size.height = *v,
            (K::MaxWidth, V::Lpa(v)) => l.max_size.width = *v,
            (K::MaxHeight, V::Lpa(v)) => l.max_size.height = *v,
            (K::AspectRatio, V::OptNumber(v)) => l.aspect_ratio = v.map(|n| n.0),
            (K::Top, V::Lpa(v)) => l.inset.top = *v,
            (K::Right, V::Lpa(v)) => {
                l.inset.right = *v;
                self.pending.logical_overrides.inset.override_side(false);
            }
            (K::Bottom, V::Lpa(v)) => l.inset.bottom = *v,
            (K::Left, V::Lpa(v)) => {
                l.inset.left = *v;
                self.pending.logical_overrides.inset.override_side(true);
            }
            (
                K::Margin
                | K::MarginHorizontal
                | K::MarginVertical
                | K::MarginTop
                | K::MarginRight
                | K::MarginBottom
                | K::MarginLeft,
                v,
            ) => {
                let (length, var) = match v {
                    V::Lpa(v) => (*v, None),
                    V::EnvLength(p, var) => (LengthPercentageAuto::length(p.0), Some(*var)),
                    _ => return Err(StyleError::InvalidValue),
                };
                let m = &mut l.margin;
                for &side in edges(key) {
                    *[&mut m.top, &mut m.right, &mut m.bottom, &mut m.left][side] = length;
                    self.pending.env.margin[side] = var;
                    match side {
                        1 => self.pending.logical_overrides.margin.override_side(false),
                        3 => self.pending.logical_overrides.margin.override_side(true),
                        _ => {}
                    }
                }
            }
            (
                K::Padding
                | K::PaddingHorizontal
                | K::PaddingVertical
                | K::PaddingTop
                | K::PaddingRight
                | K::PaddingBottom
                | K::PaddingLeft,
                v,
            ) => {
                let (length, var) = match v {
                    V::Lp(v) => (*v, None),
                    V::EnvLength(p, var) => (LengthPercentage::length(p.0), Some(*var)),
                    _ => return Err(StyleError::InvalidValue),
                };
                let p = &mut l.padding;
                for &side in edges(key) {
                    *[&mut p.top, &mut p.right, &mut p.bottom, &mut p.left][side] = length;
                    self.pending.env.padding[side] = var;
                    match side {
                        1 => self.pending.logical_overrides.padding.override_side(false),
                        3 => self.pending.logical_overrides.padding.override_side(true),
                        _ => {}
                    }
                }
            }
            (K::Gap, V::Lp(v)) => {
                l.gap = taffy::Size {
                    width: *v,
                    height: *v,
                };
            }
            (K::RowGap, V::Lp(v)) => l.gap.height = *v,
            (K::ColumnGap, V::Lp(v)) => l.gap.width = *v,
            (K::BorderWidth, V::Points(w)) => self.set_border_width(&[0, 1, 2, 3], *w),
            (K::BorderTopWidth, V::Points(w)) => self.set_border_width(&[0], *w),
            (K::BorderRightWidth, V::Points(w)) => self.set_border_width(&[1], *w),
            (K::BorderBottomWidth, V::Points(w)) => self.set_border_width(&[2], *w),
            (K::BorderLeftWidth, V::Points(w)) => self.set_border_width(&[3], *w),
            (K::ZIndex, V::Number(n)) => self.z_index = n.0 as i32,
            (K::VerticalAlign, V::VerticalAlign(v)) => self.vertical_align = *v,
            (K::Direction, V::OptBool(v)) => self.direction = *v,
            (K::MarginStart, V::OptLpa(v)) => {
                self.logical.margin[0] = *v;
                self.pending.logical_overrides.margin.clear_slot(0);
            }
            (K::MarginEnd, V::OptLpa(v)) => {
                self.logical.margin[1] = *v;
                self.pending.logical_overrides.margin.clear_slot(1);
            }
            (K::PaddingStart, V::OptLp(v)) => {
                self.logical.padding[0] = *v;
                self.pending.logical_overrides.padding.clear_slot(0);
            }
            (K::PaddingEnd, V::OptLp(v)) => {
                self.logical.padding[1] = *v;
                self.pending.logical_overrides.padding.clear_slot(1);
            }
            (K::Start, V::OptLpa(v)) => {
                self.logical.inset[0] = *v;
                self.pending.logical_overrides.inset.clear_slot(0);
            }
            (K::End, V::OptLpa(v)) => {
                self.logical.inset[1] = *v;
                self.pending.logical_overrides.inset.clear_slot(1);
            }
            (K::BorderStartWidth, V::OptPoints(w)) => self.set_logical_border_width(0, *w),
            (K::BorderEndWidth, V::OptPoints(w)) => self.set_logical_border_width(1, *w),
            (K::BorderStartColor, V::Color(c)) => {
                self.logical.border_color[0] = *c;
                self.pending.logical_overrides.border_color.clear_slot(0);
            }
            (K::BorderEndColor, V::Color(c)) => {
                self.logical.border_color[1] = *c;
                self.pending.logical_overrides.border_color.clear_slot(1);
            }
            (K::BorderTopStartRadius, V::OptPoints(r)) => {
                self.logical.radius[0] = *r;
                self.pending.logical_overrides.radius_top.clear_slot(0);
            }
            (K::BorderTopEndRadius, V::OptPoints(r)) => {
                self.logical.radius[1] = *r;
                self.pending.logical_overrides.radius_top.clear_slot(1);
            }
            (K::BorderBottomEndRadius, V::OptPoints(r)) => {
                self.logical.radius[2] = *r;
                self.pending.logical_overrides.radius_bottom.clear_slot(1);
            }
            (K::BorderBottomStartRadius, V::OptPoints(r)) => {
                self.logical.radius[3] = *r;
                self.pending.logical_overrides.radius_bottom.clear_slot(0);
            }

            // View
            (K::BackgroundColor, V::Color(c)) => {
                self.view.background_color = c.unwrap_or(Color::TRANSPARENT)
            }
            (K::BorderRadius, V::Points(r)) => self.view.border_radius = *r,
            (K::BorderTopLeftRadius, V::OptPoints(r)) => {
                self.view.corner_radius.top_left = *r;
                self.pending
                    .logical_overrides
                    .radius_top
                    .override_side(true);
            }
            (K::BorderTopRightRadius, V::OptPoints(r)) => {
                self.view.corner_radius.top_right = *r;
                self.pending
                    .logical_overrides
                    .radius_top
                    .override_side(false);
            }
            (K::BorderBottomRightRadius, V::OptPoints(r)) => {
                self.view.corner_radius.bottom_right = *r;
                self.pending
                    .logical_overrides
                    .radius_bottom
                    .override_side(false);
            }
            (K::BorderBottomLeftRadius, V::OptPoints(r)) => {
                self.view.corner_radius.bottom_left = *r;
                self.pending
                    .logical_overrides
                    .radius_bottom
                    .override_side(true);
            }
            (K::BorderColor, V::Color(c)) => self.set_border_color(&[0, 1, 2, 3], *c),
            (K::BorderTopColor, V::Color(c)) => self.set_border_color(&[0], *c),
            (K::BorderRightColor, V::Color(c)) => self.set_border_color(&[1], *c),
            (K::BorderBottomColor, V::Color(c)) => self.set_border_color(&[2], *c),
            (K::BorderLeftColor, V::Color(c)) => self.set_border_color(&[3], *c),
            (K::BorderStyle, V::BorderStyle(style, hidden)) => {
                // `none` (and `hidden`, the same outside tables) draws and
                // lays out no border whatever the widths, set before or
                // after it (CSS).
                let hidden = *hidden;
                self.view.borders.style = *style;
                if hidden != self.pending.border_hidden {
                    self.pending.border_hidden = hidden;
                    for side in 0..4 {
                        let w = if hidden {
                            Points::ZERO
                        } else {
                            self.pending.border_widths[side]
                        };
                        self.set_used_border_width(side, w);
                    }
                    self.logical.border_width = if hidden {
                        [None; 2]
                    } else {
                        self.pending.border_logical
                    };
                }
            }
            (K::BorderCurve, V::Bool(v)) => self.view.continuous_corners = *v,
            (K::TintColor, V::Color(c)) => self.view.tint_color = *c,
            (K::AccentColor, V::Color(c)) => self.view.accent_color = *c,
            (K::GlassTintColor, V::Color(c)) => self.view.glass_tint_color = *c,
            (K::ObjectFit, V::ObjectFit(v)) => self.pending.object_fit = *v,
            (K::ObjectPosition, V::ObjectPosition(v)) => self.view.object_position = *v,
            (K::BackfaceVisibility, V::Bool(v)) => self.view.backface_hidden = *v,
            (K::ImageRendering, V::Bool(v)) => {
                self.view.image_rendering = if *v {
                    ImageRendering::Pixelated
                } else {
                    ImageRendering::Auto
                }
            }
            (K::Transform, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Transform, steps)?
            }
            (K::Translate, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Translate, steps)?
            }
            (K::Rotate, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Rotate, steps)?
            }
            (K::Scale, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Scale, steps)?
            }
            (K::TransformOrigin, V::TransformOrigin(v)) => self.view.transform_origin = *v,
            (K::Opacity, V::Number(n)) => self.view.opacity = n.0.clamp(0.0, 1.0),
            (K::Overflow, V::Bool(v)) => self.view.overflow_hidden = *v,

            // Text
            (K::Color, V::Color(c)) => self.text.color = *c,
            (K::Fill, V::Paint(v)) => self.paint.fill = *v,
            (K::Stroke, V::Paint(v)) => self.paint.stroke = *v,
            (K::StrokeWidth, V::OptPoints(v)) => self.paint.stroke_width = *v,
            (K::StrokeDasharray, V::Dashes(v)) => self.paint.stroke_dasharray = v.clone(),
            (K::FontSize, V::FontSize(points, em)) => {
                self.text.font_size = *points;
                self.text.font_size_em = em.map(|n| n.0);
            }
            (K::FontWeight, V::FontWeight(v)) => self.text.font_weight = *v,
            (K::LineHeight, V::LineHeight(v)) => {
                let t = &mut self.text;
                (t.line_height, t.line_height_multiple, t.line_height_em) = match *v {
                    LineHeight::Normal => (None, None, None),
                    LineHeight::Points(p) => (Some(p), None, None),
                    LineHeight::Multiple(n) => (None, Some(n), None),
                    LineHeight::Em(n) => (None, None, Some(n)),
                };
            }
            (K::FontFamily, V::FontFamily(v)) => self.text.font_family = *v,
            (K::FontStyle, V::OptBool(v)) => self.text.italic = *v,
            (K::LetterSpacing, V::LetterSpacing(points, em)) => {
                self.text.letter_spacing = *points;
                self.text.letter_spacing_em = em.map(|n| n.0);
            }
            (K::TextDecorationLine, V::TextDecoration(v)) => self.text.decoration = *v,
            (K::TextDecorationColor, V::Color(c)) => self.text.decoration_color = *c,
            (K::PlaceholderColor, V::Color(c)) => self.text.placeholder_color = *c,
            (K::SelectionColor, V::Color(c)) => self.text.selection_color = *c,
            (K::CaretColor, V::Color(c)) => self.text.caret_color = *c,
            (K::WritingDirection, V::OptBool(v)) => self.text.writing_direction = *v,
            (K::TextAlignVertical, V::AlignVertical(v)) => self.text.align_vertical = *v,
            (K::NumberOfLines, V::NumberOfLines(v)) => self.pending.number_of_lines = *v,
            (K::TextOverflow, V::TextOverflow(v)) => self.pending.text_overflow = *v,
            (K::UserSelect, V::OptBool(v)) => self.pending.user_select = *v,
            (K::PointerEvents, V::PointerEvents(v)) => self.pending.pointer_events = *v,
            (K::FontVariant, V::FontVariant(v)) => self.text.font_variant = *v,
            (K::FontFeatureSettings, V::FontFeatureSettings(v)) => {
                self.text.font_feature_settings = *v
            }
            (K::FontVariationSettings, V::FontVariationSettings(v)) => {
                self.text.font_variation_settings = *v
            }
            (K::TextShadow, V::TextShadow(v)) => {
                self.pending.current_text_shadow = v.is_some_and(|(_, colored)| !colored);
                let widest = v.map(|(s, _)| s);
                self.text.shadow_color = widest.map(|s| s.color);
                self.text.shadow_offset = widest.map(|s| point(s.offset_x, s.offset_y));
                self.text.shadow_radius = widest.map(|s| s.radius);
            }
            (K::TextTransform, V::TextTransform(v)) => self.text.transform = *v,
            (K::TextAlign, V::TextAlign(align, physical)) => {
                self.text.text_align = *align;
                self.text.text_align_physical = *physical;
            }
            (K::TextIndent, V::TextIndent(points, em)) => {
                self.text.text_indent = *points;
                self.text.text_indent_em = em.map(|n| n.0);
            }

            // Effects
            (K::BoxShadow, V::Shadows(layers)) => {
                self.pending.current_shadows = layers
                    .iter()
                    .enumerate()
                    .filter(|(i, (_, colored))| *i < 64 && !colored)
                    .fold(0, |mask, (i, _)| mask | 1 << i);
                let list = layers.iter().map(|(l, _)| *l).collect();
                self.edit_effects(|e| e.box_shadows = list);
            }
            (K::BackgroundImage, V::Gradients(list)) => {
                let list = list.to_vec();
                self.edit_effects(|e| e.background_images = list);
            }
            (K::BackgroundClip, V::Bool(v)) => {
                let v = *v;
                self.edit_effects(|e| e.background_clip_text = v);
            }
            (K::MaskImage, V::Gradients(list)) => {
                let list = list.to_vec();
                self.edit_effects(|e| e.mask_images = list);
            }
            (K::ClipPath, V::ClipPath(clip)) => {
                let clip = clip.clone();
                self.edit_effects(|e| e.clip_path = clip);
            }
            (K::Filter, V::Filters(list)) => {
                // A `drop-shadow()` without a color is the text color's.
                self.pending.current_drop_shadows = list
                    .iter()
                    .take(64)
                    .enumerate()
                    .filter(|(_, (_, named))| !named)
                    .fold(0, |m, (i, _)| m | 1 << i);
                let list = list.iter().map(|(f, _)| *f).collect();
                self.edit_effects(|e| e.filters = list);
            }
            (K::BackdropFilter, V::Filters(list)) => {
                let list = list.iter().map(|(f, _)| *f).collect();
                self.edit_effects(|e| e.backdrop_filters = list);
            }
            (K::GlassContainerSpacing, V::Points(v)) => self.view.glass_container_spacing = *v,
            (K::GlassEffect, V::GlassEffect(v)) => {
                self.view.glass_effect = v.effect;
                self.view.glass_interactive = v.interactive;
            }
            (K::MixBlendMode, V::BlendMode(v)) => self.view.blend_mode = *v,
            (K::OutlineWidth, V::Points(width)) => {
                self.pending.outline_width = *width;
                if !self.pending.outline_hidden {
                    self.view.outline.width = *width;
                }
            }
            (K::OutlineColor, V::Color(c)) => {
                self.view.outline.color = c.unwrap_or(Outline::NONE.color)
            }
            (K::OutlineOffset, V::Points(v)) => self.view.outline.offset = *v,
            (K::OutlineStyle, V::BorderStyle(style, hidden)) => {
                // `none` draws no outline whatever the width, set before
                // or after it (CSS).
                self.view.outline.style = *style;
                self.pending.outline_hidden = *hidden;
                self.view.outline.width = if *hidden {
                    Points::ZERO
                } else {
                    self.pending.outline_width
                };
            }
            (K::Visibility, V::Bool(v)) => self.view.hidden = *v,
            (K::Cursor, V::Cursor(v)) => self.view.cursor = *v,
            (K::Transition, V::Transitions(tracks)) => {
                self.view.transition = tracks.first;
                self.view.additional_transitions.clone_from(&tracks.more);
            }
            (K::TransitionProperty, V::TransitionProps(v)) => {
                self.view.additional_transitions = None;
                self.view.transition.get_or_insert_default().properties = *v;
            }
            (K::TransitionDuration, V::Ms(ms)) => self.view.edit_transitions(|t| t.duration = ms.0),
            (K::TransitionDelay, V::Ms(ms)) => self.view.edit_transitions(|t| t.delay = ms.0),
            (K::TransitionTimingFunction, V::Easing(e)) => self.view.edit_transitions(|t| {
                t.easing = e.map(|n| n.0);
                t.spring = None;
            }),
            (K::TransitionTimingFunction, V::Spring(spring)) => {
                self.view.edit_transitions(|t| t.spring = Some(*spring))
            }
            (K::AnimationName, V::Keyframes(keyframes)) => {
                // An animation already running (a class's) keeps its
                // values; a new one takes those set before its name.
                let pending = &self.pending;
                self.view.animation = keyframes.map(|keyframes| {
                    let base = self
                        .view
                        .animation
                        .unwrap_or_else(|| pending.animation(KeyframeAnimation::new(keyframes)));
                    KeyframeAnimation { keyframes, ..base }
                });
            }
            (K::AnimationDuration, V::Ms(ms)) => {
                self.pending.animation_duration = Some(ms.0);
                if let Some(a) = self.view.animation.as_mut() {
                    a.duration = ms.0;
                }
            }
            (K::AnimationDelay, V::Ms(ms)) => {
                self.pending.animation_delay = Some(ms.0);
                if let Some(a) = self.view.animation.as_mut() {
                    a.delay = ms.0;
                }
            }
            (K::AnimationTimingFunction, V::Easing(e)) => {
                let easing = e.map(|n| n.0);
                self.pending.animation_easing = Some(easing);
                if let Some(a) = self.view.animation.as_mut() {
                    a.easing = easing;
                }
            }
            (K::AnimationIterationCount, V::Iterations(count)) => {
                self.pending.animation_iterations = Some(*count);
                if let Some(a) = self.view.animation.as_mut() {
                    a.iterations = *count;
                }
            }
            (K::AnimationFrameRate, V::OptNumber(hz)) => {
                let hz = hz.map(|n| n.0);
                self.pending.animation_frame_rate = Some(hz);
                if let Some(a) = self.view.animation.as_mut() {
                    a.frame_rate = hz;
                }
            }
            (K::TextDecorationStyle, V::DecorationStyle(v)) => self.text.decoration_style = *v,
            (K::FontSmoothing, V::FontSmoothing(v)) => self.text.font_smoothing = *v,
            (K::TextDecorationThickness, V::OptPoints(v)) => self.text.decoration_thickness = *v,
            (K::TextUnderlineOffset, V::OptPoints(v)) => self.text.underline_offset = *v,

            // Grid
            (K::GridTemplateColumns, V::GridTemplate(t)) => {
                (l.grid_template_columns, l.grid_template_column_names) = (*t.0).clone();
            }
            (K::GridTemplateRows, V::GridTemplate(t)) => {
                (l.grid_template_rows, l.grid_template_row_names) = (*t.0).clone();
            }
            (K::GridAutoColumns, V::GridTracks(v)) => l.grid_auto_columns = v.to_vec(),
            (K::GridAutoRows, V::GridTracks(v)) => l.grid_auto_rows = v.to_vec(),
            (K::GridAutoFlow, V::GridAutoFlow(v)) => l.grid_auto_flow = *v,
            (K::GridColumn, V::GridLine(v)) => l.grid_column = v.clone(),
            (K::GridRow, V::GridLine(v)) => l.grid_row = v.clone(),
            (K::GridColumnStart, V::GridPlacement(v)) => l.grid_column.start = v.clone(),
            (K::GridColumnEnd, V::GridPlacement(v)) => l.grid_column.end = v.clone(),
            (K::GridRowStart, V::GridPlacement(v)) => l.grid_row.start = v.clone(),
            (K::GridRowEnd, V::GridPlacement(v)) => l.grid_row.end = v.clone(),
            (K::JustifyItems, V::AlignItems(v)) => {
                l.justify_items = v.unwrap_or(AlignItems::STRETCH)
            }
            (K::JustifySelf, V::AlignItems(v)) => l.justify_self = *v,
            _ => return Err(StyleError::InvalidValue),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_underline_sits_where_the_browser_puts_it() {
        use super::TextDecoration;
        // WebKit at 16/24/48 pt: a 1/1.5/3 pt line, its top 1/1/2 pt
        // below the baseline.
        assert_eq!(TextDecoration::auto_underline(16.0, None), (1.0, 1.0));
        assert_eq!(TextDecoration::auto_underline(24.0, None), (1.0, 1.5));
        assert_eq!(TextDecoration::auto_underline(48.0, None), (2.0, 3.0));
        // A thickness of its own keeps the gap at half of it, at least 1.
        assert_eq!(TextDecoration::auto_underline(16.0, Some(4.0)), (2.0, 4.0));
        assert_eq!(TextDecoration::auto_underline(16.0, Some(0.0)), (1.0, 1.0));
    }

    #[test]
    fn an_underline_breaks_where_glyphs_cross_it() {
        use super::SkipInk;
        // A 1 pt line 1.5 pt below the baseline at 10 pt: the band is the
        // line itself, so ink that only dips under the baseline is kept.
        let band = SkipInk::band(1.5, 1.0, 10.0);
        assert!((band.top - 1.5).abs() < 1e-5 && (band.bottom - 2.5).abs() < 1e-5);
        assert_eq!(band.segment(0.0, 0.0, 3.0, 1.2), None);
        // A segment above the band (an `o`'s bowl) does not cross it; a
        // descender's stem does, at its x; a slanted tail across the band
        // spans the x it has inside it.
        assert_eq!(band.segment(0.0, -5.0, 3.0, 0.5), None);
        assert_eq!(band.segment(2.0, -5.0, 2.0, 3.0), Some((2.0, 2.0)));
        let (l, r) = band.segment(0.0, 0.0, 4.0, 4.0).unwrap();
        assert!((l - 1.5).abs() < 1e-5 && (r - 2.5).abs() < 1e-5);
        // The line keeps what is outside the widened crossings, and drops
        // a sliver between two close descenders.
        let mut gaps = Vec::new();
        band.push(&mut gaps, Some((5.0, 6.0)));
        band.push(&mut gaps, Some((2.0, 3.0)));
        band.push(&mut gaps, Some((7.0, 7.5)));
        // A full-em glyph (CJK) is drawn over; a Latin one is skipped.
        assert!(SkipInk::draws_over(16.0, 16.0) && !SkipInk::draws_over(9.0, 16.0));
        let near = |a: &[(f32, f32)], b: &[(f32, f32)]| {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(x, y)| (x.0 - y.0).abs() < 1e-4 && (x.1 - y.1).abs() < 1e-4)
        };
        assert!(near(&gaps[..1], &[(4.2, 6.8)]));
        let pieces = SkipInk::pieces(0.0, 10.0, &mut gaps);
        assert!(near(&pieces, &[(0.0, 1.2), (8.3, 10.0)]), "{pieces:?}");
        assert_eq!(SkipInk::pieces(0.0, 10.0, &mut []), vec![(0.0, 10.0)]);
    }

    #[test]
    fn dashed_lines_start_and_end_with_whole_dashes() {
        use super::DecorationDashes;
        let new =
            |length: f32, thickness: f32| DecorationDashes::new(Points(length), Points(thickness));
        let within = |d: DecorationDashes, from: f32, to: f32| -> Vec<(f32, f32)> {
            d.within(Points(from), Points(to))
                .map(|(start, end)| (start.0, end.0))
                .collect()
        };
        // Chrome's dashed underlines 2 px thick at one device pixel a
        // px (`underline decoration-dashed decoration-2` on 32 to 87 px of
        // text), measured on its screenshots: their dash counts and gaps.
        for (length, count, gap) in [
            (32.0, 4, 8.0 / 3.0),
            (36.0, 4, 4.0),
            (64.0, 7, 22.0 / 6.0),
            (72.0, 8, 24.0 / 7.0),
            (74.0, 8, 26.0 / 7.0),
            (87.0, 9, 33.0 / 8.0),
        ] {
            let d = new(length, 2.0);
            assert_eq!((d.dash, d.count), (Points(6.0), count), "{length}");
            assert!((d.gap.0 - gap).abs() < 1e-4, "{length}: gap {:?}", d.gap);
        }
        // Any length: whole dashes at both ends, with the gap nearest two
        // thicknesses that one dash more or fewer would give.
        for t in [1.0f32, 1.5, 2.0, 3.0] {
            let dash = 3.0 * t;
            let mut length = 2.0 * dash + 0.25;
            while length < 300.0 {
                let d = new(length, t);
                let dashes = within(d, 0.0, length);
                assert_eq!(dashes.len() as u32, d.count, "{t} {length}");
                assert!(d.count >= 2 && d.gap.0 > 0.0, "{t} {length}: {d:?}");
                assert_eq!(dashes[0].0, 0.0);
                let end = dashes[dashes.len() - 1].1;
                assert!((end - length).abs() < 1e-3, "{t} {length}: ends at {end}");
                for (start, end) in &dashes {
                    assert!(
                        (end - start - dash).abs() < 1e-3,
                        "{t} {length}: {dashes:?}"
                    );
                }
                for n in [d.count - 1, d.count + 1] {
                    let other = (length - n as f32 * dash) / (n as f32 - 1.0);
                    if n >= 2 && other > 0.0 {
                        assert!(
                            (d.gap.0 - 2.0 * t).abs() <= (other - 2.0 * t).abs() + 1e-4,
                            "{t} {length}: gap {:?} rather than {other}",
                            d.gap
                        );
                    }
                }
                length += 0.25;
            }
        }
        // Too short for two dashes: one, the whole line, as Chrome draws it.
        let short = new(12.0, 2.0);
        assert_eq!(
            (short.dash, short.gap, short.count),
            (Points(12.0), Points(0.0), 1)
        );
        assert_eq!(within(short, 0.0, 12.0), [(0.0, 12.0)]);
        assert_eq!(within(new(0.0, 2.0), 0.0, 0.0), []);
        assert_eq!(within(new(f32::NAN, 2.0), 0.0, 9.0), []);
        assert_eq!(new(30.0, 0.0).count, 1);
    }

    #[test]
    fn a_dashed_line_drawn_in_pieces_has_the_dashes_of_the_whole() {
        use super::DecorationDashes;
        let d = DecorationDashes::new(Points(64.0), Points(2.0));
        let within = |from: f32, to: f32| -> Vec<(f32, f32)> {
            d.within(Points(from), Points(to))
                .map(|(start, end)| (start.0, end.0))
                .collect()
        };
        let whole = within(0.0, 64.0);
        // Cut inside the third and the fourth dash.
        let mut joined: Vec<(f32, f32)> = Vec::new();
        for (from, to) in [(0.0, 20.5), (20.5, 33.0), (33.0, 64.0)] {
            for (start, end) in within(from, to) {
                assert!(start >= from && end <= to, "{from}..{to}: {start}..{end}");
                match joined.last_mut() {
                    Some(last) if last.1 == start => last.1 = end,
                    _ => joined.push((start, end)),
                }
            }
        }
        assert_eq!(joined.len(), whole.len(), "{joined:?}");
        for (a, b) in joined.iter().zip(&whole) {
            assert!(
                (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4,
                "{joined:?}"
            );
        }
        // A piece between two dashes has none.
        assert_eq!(within(6.5, 9.5), []);
    }

    #[test]
    fn a_span_drawn_in_several_fonts_makes_one_decoration_line() {
        use super::decoration_strokes;
        let strokes = |pieces: &[(u32, f32, f32)]| {
            let mut out = Vec::new();
            decoration_strokes(
                pieces,
                |&(span, left, right)| (span, Points(left), Points(right)),
                |run, left, right| out.push((run.len(), left.0, right.0)),
            );
            out
        };
        // Span 1 in two fonts, span 2, then span 1 again past a gap (on
        // the other side of a right-to-left word) in two runs a rounding
        // apart.
        assert_eq!(
            strokes(&[
                (1, 0.0, 20.0),
                (1, 20.0, 35.5),
                (2, 35.5, 50.0),
                (1, 60.0, 70.0),
                (1, 70.2, 80.0),
            ]),
            [(2, 0.0, 35.5), (1, 35.5, 50.0), (2, 60.0, 80.0)]
        );
        // Right to left: the runs come from the right.
        assert_eq!(
            strokes(&[(1, 30.0, 50.0), (1, 10.0, 30.0), (1, 0.0, 9.0)]),
            [(2, 10.0, 50.0), (1, 0.0, 9.0)]
        );
        assert_eq!(strokes(&[]), []);
    }

    #[test]
    fn vertical_align_takes_baseline_shifts() {
        use super::{StyleKey, StyleValue, VerticalAlign};
        use crate::geometry::{percentage, px};
        let parse = |v: StyleValue<'_>| match StyleKey::VerticalAlign.parse_value(v) {
            Ok(super::PropertyValue::VerticalAlign(a)) => Some(a),
            _ => None,
        };
        assert_eq!(parse(StyleValue::Str("super")), Some(VerticalAlign::Super));
        assert_eq!(parse(StyleValue::Str("sub")), Some(VerticalAlign::Sub));
        assert_eq!(
            parse(StyleValue::Number(-3.0)),
            Some(VerticalAlign::Length(px(-3.0)))
        );
        assert_eq!(
            parse(StyleValue::Str("0.25rem")),
            Some(VerticalAlign::Length(px(4.0)))
        );
        assert_eq!(
            parse(StyleValue::Str("-20%")),
            Some(VerticalAlign::Percent(percentage(-0.2)))
        );
        // `top` and `bottom` (the line box's) and other words are refused.
        assert_eq!(parse(StyleValue::Str("top")), None);
        assert_eq!(parse(StyleValue::Str("up")), None);
        assert_eq!(parse(StyleValue::Number(f32::NAN)), None);

        // Super and sub are of the parent's font size, in whole points; a
        // percentage of the line height; the font's edges shift nothing.
        let (font, line) = (px(16.0), px(20.0));
        let shift = |a: VerticalAlign| a.baseline_shift(font, line);
        assert_eq!(shift(VerticalAlign::Super), Some(px(6.0)));
        assert_eq!(shift(VerticalAlign::Sub), Some(px(-4.0)));
        assert_eq!(
            shift(VerticalAlign::Percent(percentage(0.5))),
            Some(px(10.0))
        );
        assert_eq!(shift(VerticalAlign::Length(px(-2.0))), Some(px(-2.0)));
        assert_eq!(shift(VerticalAlign::Baseline), Some(px(0.0)));
        assert_eq!(shift(VerticalAlign::Middle), None);
    }

    #[test]
    fn durations_read_their_unit_in_any_case() {
        use super::{StyleValue, duration};
        assert_eq!(duration(StyleValue::Str("150ms")), Ok(150.0));
        assert_eq!(duration(StyleValue::Str("150MS")), Ok(150.0));
        assert_eq!(duration(StyleValue::Str("0.2S")), Ok(200.0));
    }

    #[test]
    fn font_family_lists_name_their_families_in_order() {
        use super::{FamilyName, font_families};
        let list: Vec<_> =
            font_families(" Inter , \"Noto Sans SC\",'Brand Mono', ui-monospace, sans-serif,")
                .collect();
        assert_eq!(
            list,
            [
                FamilyName::Named("Inter"),
                FamilyName::Named("Noto Sans SC"),
                FamilyName::Named("Brand Mono"),
                FamilyName::Monospace,
                FamilyName::System,
            ]
        );
        assert_eq!(
            font_families("serif").collect::<Vec<_>>(),
            [FamilyName::Serif]
        );
        assert_eq!(
            font_families("ui-rounded").collect::<Vec<_>>(),
            [FamilyName::Rounded]
        );
        assert_eq!(font_families(" , ").count(), 0);
    }

    #[test]
    fn generic_families_are_keywords_in_any_case() {
        use super::{FamilyName, css_font_families, font_families, for_each_font_family};
        let value = "Monospace, SANS-SERIF, Serif, UI-Rounded, 'Monospace'";
        let expected = [
            FamilyName::Monospace,
            FamilyName::System,
            FamilyName::Serif,
            FamilyName::Rounded,
            FamilyName::Named("Monospace"),
        ];
        assert_eq!(font_families(value).collect::<Vec<_>>(), expected);
        let mut resolved = Vec::new();
        for_each_font_family(value, |family| {
            resolved.push(match family {
                FamilyName::Named(name) => format!("named {name}"),
                generic => format!("{generic:?}"),
            })
        });
        assert_eq!(
            resolved,
            ["Monospace", "System", "Serif", "Rounded", "named Monospace"]
        );
        // The web runtime already writes them as keywords.
        assert_eq!(css_font_families("Monospace"), "Monospace");
    }

    #[test]
    fn family_names_remain_copy_and_borrowed() {
        fn is_copy<T: Copy>() {}
        is_copy::<FamilyName<'_>>();
        let name = String::from("Inter");
        let FamilyName::Named(borrowed) = font_families(&name).next().unwrap() else {
            panic!("expected named family");
        };
        assert_eq!(borrowed.as_ptr(), name.as_ptr());
    }

    #[test]
    fn decoded_families_keep_whitespace_semantics() {
        for input in [
            "\u{2003}Inter\u{2003}, serif",
            "\u{000b}Inter\u{000b}, serif",
            "'\u{2003}Inter\u{000b}', serif",
        ] {
            assert_eq!(decoded_families(input), decoded_families("Inter, serif"));
        }
    }

    fn decoded_families(value: &str) -> Vec<String> {
        let mut out = Vec::new();
        for_each_font_family(value, |family| out.push(format!("{family:?}")));
        out
    }

    #[test]
    fn quoted_family_names_keep_their_commas() {
        use super::{FamilyName, css_font_families, font_families};
        assert_eq!(
            font_families("'ACME, Inc', serif").collect::<Vec<_>>(),
            [FamilyName::Named("ACME, Inc"), FamilyName::Serif]
        );
        assert_eq!(
            font_families("\"Brand, Display\" , 'monospace', ui-monospace").collect::<Vec<_>>(),
            [
                FamilyName::Named("Brand, Display"),
                FamilyName::Named("monospace"),
                FamilyName::Monospace,
            ]
        );
        // An unclosed quote runs to the end.
        assert_eq!(
            font_families("Inter, 'Noto, Sans").collect::<Vec<_>>(),
            [FamilyName::Named("Inter"), FamilyName::Named("Noto, Sans"),]
        );
        assert_eq!(
            css_font_families("SF Mono, Menlo, PingFang SC, monospace"),
            "\"SF Mono\", \"Menlo\", \"PingFang SC\", monospace"
        );
        assert_eq!(
            css_font_families("'ACME, Inc', serif"),
            "\"ACME, Inc\", serif"
        );
        assert_eq!(css_font_families(" , "), "");

        assert_eq!(
            decoded_families(r#"'A\\B', monospace"#),
            [r#"Named("A\\B")"#, "Monospace"]
        );
        assert_eq!(
            decoded_families(r#""A\"B", serif"#),
            [r#"Named("A\"B")"#, "Serif"]
        );

        // Quotes and backslashes inside family names round-trip identically
        // through css_font_families -> CanvasFont::parse -> text_style -> for_each_font_family.
        for raw in [
            "'A\"B', serif",
            "\"A\\\"B\", serif",
            "'A\\\\B', monospace",
            "a\\b, sans-serif",
            "'Quote\\'s, Back\\\\slash', ui-rounded",
        ] {
            let expected = decoded_families(raw);
            let css_list = css_font_families(raw);
            assert_eq!(decoded_families(&css_list), expected, "{raw}");
            let shorthand = format!("13px {css_list}");
            let parsed = crate::canvas::CanvasFont::parse(&shorthand).expect("valid CSS font");
            let text_family = parsed.text_style().font_family.expect("has font_family");
            assert_eq!(decoded_families(&text_family.name()), expected, "{raw}");
        }
        assert_eq!(
            font_families("'A\"B', serif").collect::<Vec<_>>(),
            [FamilyName::Named("A\"B"), FamilyName::Serif]
        );
        assert_eq!(
            font_families("'A\\\\B', monospace").collect::<Vec<_>>(),
            [FamilyName::Named("A\\\\B"), FamilyName::Monospace]
        );
    }

    use super::*;
    use crate::geometry::{relative, size};

    /// `fill`, `stroke`, `strokeWidth` and `strokeDasharray` take what CSS
    /// takes for them.
    #[test]
    fn svg_paint_properties() {
        let mut s = Style::default();
        s.set("fill", StyleValue::Str("#ff0000")).unwrap();
        s.set("stroke", StyleValue::Str("currentColor")).unwrap();
        s.set("strokeWidth", StyleValue::Str("2px")).unwrap();
        s.set("strokeDasharray", StyleValue::Str("4, 2 1")).unwrap();
        assert_eq!(s.paint.fill, Some(SvgPaint::Color(Color(0xff00_00ff))));
        assert_eq!(s.paint.stroke, Some(SvgPaint::CurrentColor));
        assert_eq!(s.paint.stroke_width, Some(px(2.0)));
        assert_eq!(
            s.paint.stroke_dasharray.as_deref(),
            Some(&[px(4.0), px(2.0), px(1.0)][..])
        );
        s.set("strokeDasharray", StyleValue::Number(3.0)).unwrap();
        assert_eq!(s.paint.stroke_dasharray.as_deref(), Some(&[px(3.0)][..]));
        // `none`, and dashes that add up to nothing: a solid line.
        for none in ["none", "0 0"] {
            s.set("strokeDasharray", StyleValue::Str(none)).unwrap();
            assert_eq!(s.paint.stroke_dasharray.as_deref(), Some(&[][..]));
        }
        s.set("fill", StyleValue::Str("none")).unwrap();
        assert_eq!(s.paint.fill, Some(SvgPaint::None));
        // Negative lengths are invalid, as in CSS.
        assert!(s.set("strokeWidth", StyleValue::Number(-1.0)).is_err());
        assert!(s.set("strokeDasharray", StyleValue::Str("4 -2")).is_err());
        assert!(s.set("fill", StyleValue::Str("nope")).is_err());
        s.set("stroke", StyleValue::Null).unwrap();
        assert_eq!(s.paint.stroke, None);
    }

    #[test]
    fn transform_properties_keep_css_order_and_their_bindings() {
        use TransformKind::*;

        use crate::animation::AnimationProp::Transform as Step;
        let kinds = |s: &Style| {
            s.view
                .transform
                .ops()
                .iter()
                .map(|o| o.kind)
                .collect::<Vec<_>>()
        };
        let mut s = Style::default();
        s.set_transform(TransformProperty::Scale, &[(Scale, 1.0, Some(7))])
            .unwrap();
        // A `transform` list with an animated step.
        s.set_transform(TransformProperty::Transform, &[(RotateY, 0.0, Some(9))])
            .unwrap();
        assert_eq!(s.animated, vec![(Step(0), 7), (Step(1), 9)]);
        // `translate` goes before them, moving their bindings.
        s.set_key(StyleKey::Translate, StyleValue::Str("10px 20px"))
            .unwrap();
        assert_eq!(kinds(&s), [TranslateX, TranslateY, Scale, RotateY]);
        assert_eq!(s.animated, vec![(Step(2), 7), (Step(3), 9)]);
        // Unset, a property's steps and bindings go.
        s.set_key(StyleKey::Scale, StyleValue::Null).unwrap();
        assert_eq!(kinds(&s), [TranslateX, TranslateY, RotateY]);
        assert_eq!(s.animated, vec![(Step(2), 9)]);
        // A Rust component's bound step goes after them all.
        StyleDecl::Transform(Rotate, 0.0, Some(11))
            .apply(&mut s)
            .unwrap();
        s.set_key(StyleKey::Rotate, StyleValue::Number(30.0))
            .unwrap();
        assert_eq!(kinds(&s), [TranslateX, TranslateY, Rotate, RotateY, Rotate]);
        assert_eq!(s.animated, vec![(Step(3), 9), (Step(4), 11)]);
        // CSS's string replaces the list, its binding with it.
        s.set_key(StyleKey::Transform, StyleValue::Str("skewX(5deg)"))
            .unwrap();
        assert_eq!(kinds(&s), [TranslateX, TranslateY, Rotate, SkewX, Rotate]);
        assert_eq!(s.animated, vec![(Step(4), 11)]);
        assert_eq!(
            s.set_key(StyleKey::Transform, StyleValue::Str("rotate(45)")),
            Err(StyleError::InvalidValue)
        );
    }

    #[test]
    fn aspect_ratios_and_font_variants_take_css_strings() {
        let ratio = |v| {
            let mut s = Style::default();
            s.set("aspectRatio", v).map(|_| s.layout.aspect_ratio)
        };
        assert_eq!(ratio(StyleValue::Str("16 / 9")), Ok(Some(16.0 / 9.0)));
        assert_eq!(ratio(StyleValue::Str("2/1")), Ok(Some(2.0)));
        assert_eq!(ratio(StyleValue::Str("1.5")), Ok(Some(1.5)));
        assert_eq!(ratio(StyleValue::Number(1.5)), Ok(Some(1.5)));
        assert_eq!(ratio(StyleValue::Str("auto")), Ok(None));
        assert_eq!(
            ratio(StyleValue::Str("1 / 0")),
            Err(StyleError::InvalidValue)
        );
        // A number is held to the same rule as a string: a ratio is positive
        // and finite, or layout divides by it.
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                ratio(StyleValue::Number(bad)),
                Err(StyleError::InvalidValue),
                "{bad}"
            );
        }
        let mut s = Style::default();
        s.set("fontVariant", StyleValue::Str("tabular-nums small-caps"))
            .unwrap();
        let v = s.text.font_variant.unwrap();
        assert!(v.has(FontVariant::TABULAR_NUMS) && v.has(FontVariant::SMALL_CAPS));
    }

    #[test]
    fn line_height_numbers_are_points() {
        let mut s = Style::default();
        s.set("lineHeight", StyleValue::Number(20.0)).unwrap();
        assert_eq!(s.text.line_height, Some(px(20.0)));
        // Strings are what classes write: a multiple, or a length.
        s.set("lineHeight", StyleValue::Str("1.5")).unwrap();
        assert_eq!(
            (s.text.line_height, s.text.line_height_multiple),
            (None, Some(1.5))
        );
        s.set("lineHeight", StyleValue::Str("150%")).unwrap();
        assert_eq!(s.text.line_height_em, Some(1.5));
        s.set("lineHeight", StyleValue::Str("20px")).unwrap();
        assert_eq!(s.text.line_height, Some(px(20.0)));
        // Units are ASCII case-insensitive.
        s.set("lineHeight", StyleValue::Str("24PX")).unwrap();
        assert_eq!(s.text.line_height, Some(px(24.0)));
        s.set("lineHeight", StyleValue::Str("1.25EM")).unwrap();
        assert_eq!(s.text.line_height_em, Some(1.25));
        s.set("lineHeight", StyleValue::Null).unwrap();
        assert_eq!(
            (
                s.text.line_height,
                s.text.line_height_multiple,
                s.text.line_height_em
            ),
            (None, None, None)
        );
    }

    #[test]
    fn font_size_takes_ems_and_percentages() {
        let mut s = Style::default();
        s.set("fontSize", StyleValue::Number(16.0)).unwrap();
        assert_eq!(
            (s.text.font_size, s.text.font_size_em),
            (Some(px(16.0)), None)
        );
        s.set("fontSize", StyleValue::Str("0.875em")).unwrap();
        assert_eq!((s.text.font_size, s.text.font_size_em), (None, Some(0.875)));
        s.set("fontSize", StyleValue::Str("150%")).unwrap();
        assert_eq!(s.text.font_size_em, Some(1.5));
        s.set("fontSize", StyleValue::Str("20px")).unwrap();
        assert_eq!(
            (s.text.font_size, s.text.font_size_em),
            (Some(px(20.0)), None)
        );
        assert!(s.set("fontSize", StyleValue::Str("-1em")).is_err());
        // Rust's `text_size(relative(..))` writes the same value.
        let rel = StyleKey::FontSize
            .length_value(crate::geometry::relative(0.5).into())
            .unwrap();
        assert_eq!(rel, PropertyValue::FontSize(None, Some(OrderedFloat(0.5))));
        s.set("fontSize", StyleValue::Null).unwrap();
        assert_eq!((s.text.font_size, s.text.font_size_em), (None, None));
    }

    #[test]
    fn values_parse_once_and_apply_typed() {
        let key = StyleKey::PaddingTop;
        let value = key.parse_value(StyleValue::Str("25%")).unwrap();
        assert_eq!(value, PropertyValue::Lp(LengthPercentage::percent(0.25)));
        let mut s = Style::default();
        s.apply_value(key, &value).unwrap();
        assert_eq!(s.layout.padding.top, LengthPercentage::percent(0.25));
        // A value of another property's kind is rejected.
        assert_eq!(
            s.apply_value(key, &PropertyValue::Color(None)),
            Err(StyleError::InvalidValue)
        );
        // `null` is the property's default.
        s.apply_value(key, &PropertyValue::Default).unwrap();
        assert_eq!(s.layout.padding.top, LengthPercentage::length(0.0));
        // Equal values hash alike, signed zeros included.
        let hash = |v: &PropertyValue| {
            use std::hash::{BuildHasher, BuildHasherDefault};
            BuildHasherDefault::<rustc_hash::FxHasher>::default().hash_one(v)
        };
        let (a, b) = (
            PropertyValue::Points(px(0.0)),
            PropertyValue::Points(px(-0.0)),
        );
        assert_eq!(a, b);
        assert_eq!(hash(&a), hash(&b));
    }

    #[test]
    fn typed_lengths_are_the_numbers_and_percentages_of_styles() {
        use crate::geometry::{Length, percentage};
        for key in [
            StyleKey::Width,
            StyleKey::MarginLeft,
            StyleKey::Gap,
            StyleKey::LineHeight,
        ] {
            assert_eq!(
                key.length_value(px(12.0).into()),
                key.parse_value(StyleValue::Number(12.0))
            );
        }
        assert_eq!(
            StyleKey::Width.length_value(percentage(0.5).into()),
            StyleKey::Width.parse_value(StyleValue::Str("50%"))
        );
        assert_eq!(
            StyleKey::Top.length_value(Length::Auto),
            StyleKey::Top.parse_value(StyleValue::Str("auto"))
        );
        assert!(StyleKey::Padding.length_value(Length::Auto).is_err());
    }

    #[test]
    fn parse_colors() {
        assert_eq!(Color::parse("#fff"), Some(Color(0xffff_ffff)));
        assert_eq!(Color::parse("#f008"), Some(Color(0xff00_0088)));
        assert_eq!(Color::parse("#123456"), Some(Color(0x1234_56ff)));
        assert_eq!(Color::parse("#12345678"), Some(Color(0x1234_5678)));
        assert_eq!(Color::parse("rgb(255, 0, 10)"), Some(Color(0xff00_0aff)));
        assert_eq!(Color::parse("rgba(0,0,0,0.5)"), Some(Color(0x0000_0080)));
        assert_eq!(Color::parse("white"), Some(Color(0xffff_ffff)));
        assert_eq!(Color::parse("#12"), None);
        assert_eq!(Color::parse("nope"), None);
    }

    #[test]
    fn env_on_padding_and_margin() {
        use EnvVar::*;
        let mut s = Style::default();
        let k = StyleValue::Str;
        s.set("paddingBottom", k("env(keyboard-inset-height)"))
            .unwrap();
        assert_eq!(
            s.pending.env.padding,
            [None, None, Some(KeyboardInsetHeight), None]
        );
        assert_eq!(s.layout.padding.bottom, LengthPercentage::length(0.0));
        // `calc()` adds a length, on either side.
        s.set("paddingTop", k("calc(env(safe-area-inset-top) + 8px)"))
            .unwrap();
        assert_eq!(s.pending.env.padding[0], Some(SafeAreaInsetTop));
        assert_eq!(s.layout.padding.top, LengthPercentage::length(8.0));
        s.set("marginLeft", k("calc(0.5rem + env(safe-area-inset-left))"))
            .unwrap();
        assert_eq!(s.pending.env.margin[3], Some(SafeAreaInsetLeft));
        assert_eq!(s.layout.margin.left, LengthPercentageAuto::length(8.0));
        // Margins may go below zero.
        s.set("marginBottom", k("calc(env(keyboard-inset-height) + -4px)"))
            .unwrap();
        assert_eq!(s.layout.margin.bottom, LengthPercentageAuto::length(-4.0));
        // Shorthands set every edge they cover.
        s.set("paddingHorizontal", k("env(safe-area-inset-right)"))
            .unwrap();
        assert_eq!(s.pending.env.padding[1], Some(SafeAreaInsetRight));
        assert_eq!(s.pending.env.padding[3], Some(SafeAreaInsetRight));
        s.set("margin", k("env(safe-area-inset-top)")).unwrap();
        assert_eq!(s.pending.env.margin, [Some(SafeAreaInsetTop); 4]);
        // An unknown variable is its fallback.
        s.set("paddingRight", k("env(titlebar-area-x, 12px)"))
            .unwrap();
        assert_eq!(s.pending.env.padding[1], None);
        assert_eq!(s.layout.padding.right, LengthPercentage::length(12.0));
        // A known one ignores its fallback.
        s.set("paddingRight", k("env(safe-area-inset-right, 12px)"))
            .unwrap();
        assert_eq!(s.pending.env.padding[1], Some(SafeAreaInsetRight));
        assert_eq!(s.layout.padding.right, LengthPercentage::length(0.0));
        // A plain value or a reset drops the term.
        s.set("paddingTop", StyleValue::Number(4.0)).unwrap();
        s.set("paddingBottom", StyleValue::Null).unwrap();
        s.set("margin", StyleValue::Null).unwrap();
        assert_eq!(s.pending.env.padding[0], None);
        assert_eq!(s.pending.env.padding[2], None);
        assert_eq!(s.pending.env.margin, [None; 4]);
        // Anything else is rejected.
        for v in [
            "env(titlebar-area-x)",
            "env(safe-area-inset-top) + 8px",
            "calc(env(safe-area-inset-top)+8px)",
            "calc(env(safe-area-inset-top) - 8px)",
            "calc(env(safe-area-inset-top) + env(keyboard-inset-height))",
            "calc(env(safe-area-inset-top) + 10%)",
            "calc(env(safe-area-inset-top) + 1px + 2px)",
            "max(env(safe-area-inset-top), 8px)",
        ] {
            assert_eq!(
                s.set("paddingTop", k(v)),
                Err(StyleError::InvalidValue),
                "{v}"
            );
        }
        // Padding is never negative.
        assert_eq!(
            s.set("paddingTop", k("calc(env(safe-area-inset-top) + -8px)")),
            Err(StyleError::InvalidValue)
        );
        // Only padding and margin's physical edges take `env()`.
        for key in ["paddingStart", "marginEnd", "top", "width", "gap"] {
            assert!(s.set(key, k("env(safe-area-inset-top)")).is_err(), "{key}");
        }
    }

    #[test]
    fn react_native_defaults() {
        let s = Style::default();
        assert_eq!(s.layout.flex_direction, FlexDirection::Column);
        assert_eq!(s.layout.flex_shrink, 0.0);
        assert_eq!(s.layout.position, Position::Relative);
        // Unset: `flex-start` once laid out outside grids.
        assert_eq!(s.layout.align_content, AlignContent::NORMAL);
        let mut layout = s.layout.clone();
        resolve_normal_alignment(&mut layout);
        assert_eq!(layout.align_content, AlignContent::FLEX_START);
        assert_eq!(s.layout.min_size.width, LengthPercentageAuto::length(0.0));
    }

    /// A negative or endless size is no CSS: the box took it as 0 (a
    /// negative `maxWidth`, `width`) or grew without end (`minWidth`
    /// of infinity) rather than ignore the declaration.
    #[test]
    fn sizes_below_zero_or_not_finite_are_rejected() {
        let mut s = Style::default();
        let keys = [
            "width",
            "height",
            "minWidth",
            "minHeight",
            "maxWidth",
            "maxHeight",
            "flexBasis",
        ];
        for key in keys {
            for v in [
                StyleValue::Number(-10.0),
                StyleValue::Number(f32::NAN),
                StyleValue::Number(f32::INFINITY),
                StyleValue::Str("-10%"),
                StyleValue::Str("NaN%"),
                StyleValue::Str("inf%"),
            ] {
                assert_eq!(s.set(key, v), Err(StyleError::InvalidValue), "{key} {v:?}");
            }
            // Zero, however it is written, is no size below zero.
            s.set(key, StyleValue::Number(-0.0)).unwrap();
            s.set(key, StyleValue::Str("0%")).unwrap();
        }
        // Insets and margins reach outside the box.
        s.set("top", StyleValue::Number(-10.0)).unwrap();
        s.set("marginLeft", StyleValue::Number(-10.0)).unwrap();
    }

    #[test]
    fn auto_minimum_sizes_are_css_automatic_minimums() {
        let mut s = Style::default();
        s.set("minWidth", StyleValue::Str("auto")).unwrap();
        s.set("minHeight", StyleValue::Str("auto")).unwrap();
        assert_eq!(s.layout.min_size.width, LengthPercentageAuto::auto());
        assert_eq!(s.layout.min_size.height, LengthPercentageAuto::auto());
        // Unset again: back to Yoga's 0.
        s.set("minWidth", StyleValue::Null).unwrap();
        assert_eq!(s.layout.min_size.width, LengthPercentageAuto::length(0.0));
    }

    #[test]
    fn css_alignment_keywords() {
        let mut s = Style::default();
        let k = StyleValue::Str;
        for key in ["alignItems", "alignSelf", "justifyItems", "justifySelf"] {
            for v in ["start", "end", "self-start", "self-end"] {
                s.set(key, k(v)).unwrap();
            }
        }
        assert_eq!(s.layout.justify_self, Some(AlignItems::SELF_END));
        for key in ["alignContent", "justifyContent"] {
            s.set(key, k("end")).unwrap();
            assert_eq!(s.set(key, k("self-end")), Err(StyleError::InvalidValue));
        }
        assert_eq!(s.layout.align_content, AlignContent::END);
        s.set("alignContent", k("normal")).unwrap();
        assert_eq!(s.layout.align_content, AlignContent::NORMAL);
        s.set("justifyContent", StyleValue::Null).unwrap();
        assert_eq!(s.layout.justify_content, AlignContent::NORMAL);
        // A grid keeps CSS's `normal`; other containers take `flex-start`.
        s.set("display", k("grid")).unwrap();
        let mut grid = s.layout.clone();
        resolve_normal_alignment(&mut grid);
        assert_eq!(grid.align_content, AlignContent::NORMAL);
        assert_eq!(
            s.set("gridTemplateColumns", k("[a] 40px [b")),
            Err(StyleError::InvalidValue)
        );
        s.set("gridTemplateRows", k("[a] 40px [b] 1fr")).unwrap();
        assert_eq!(s.layout.grid_template_row_names.len(), 3);
        s.set("gridTemplateRows", StyleValue::Null).unwrap();
        assert!(s.layout.grid_template_row_names.is_empty());
    }

    #[test]
    fn grid_auto_flow_validation() {
        let mut s = Style::default();
        s.set("gridAutoFlow", StyleValue::Str("dense column"))
            .unwrap();
        assert_eq!(s.layout.grid_auto_flow, taffy::GridAutoFlow::ColumnDense);
        for bad in [
            "",
            "   ",
            "row column",
            "row row",
            "dense dense",
            "row dense column",
        ] {
            assert_eq!(
                s.set("gridAutoFlow", StyleValue::Str(bad)),
                Err(StyleError::InvalidValue),
                "{bad:?}"
            );
        }
        assert_eq!(s.layout.grid_auto_flow, taffy::GridAutoFlow::ColumnDense);
        s.set("gridAutoFlow", StyleValue::Null).unwrap();
        assert_eq!(s.layout.grid_auto_flow, taffy::GridAutoFlow::Row);
    }

    #[test]
    fn transform_origins() {
        let p = |s| TransformOrigin::parse(s).unwrap();
        assert_eq!(p("top left").x, relative(0.0));
        assert_eq!(p("top left").y, relative(0.0));
        assert_eq!(p("bottom").y, relative(1.0));
        assert_eq!(p("bottom").x, relative(0.5));
        assert_eq!(p("10px 25%").x, DefiniteLength::from(px(10.0)));
        assert_eq!(p("10px 25%").y, relative(0.25));
        assert_eq!(p("right 5 3").z, px(3.0));
        assert_eq!(p("center top").y, relative(0.0));
        assert_eq!(
            p("0 0").offset(size(px(100.0), px(50.0))),
            (point(px(-50.0), px(-25.0)), Points::ZERO)
        );
        assert_eq!(p("10PX 0").x, DefiniteLength::from(px(10.0)));
        assert_eq!(p("right 5 3Px").z, px(3.0));
        assert!(TransformOrigin::parse("sideways").is_none());
    }

    #[test]
    fn font_variation_settings_parse_css() {
        let parse = FontVariationSettings::parse;
        let settings = parse("'wdth' 75, \"GRAD\" -12.5, 'wdth' 60").unwrap();
        assert_eq!(settings.axes(), [(*b"GRAD", -12.5), (*b"wdth", 60.0)]);
        assert_eq!(settings.css(), "\"GRAD\" -12.5, \"wdth\" 60");
        assert_eq!(parse(settings.css()), Some(settings));
        assert_eq!(parse("'GRAD' -0"), parse("'GRAD' 0"));
        assert_eq!(parse(" NORMAL "), Some(Default::default()));
        for invalid in [
            "",
            "GRAD 1",
            "'GRAD'",
            "'GRAD' on",
            "'GRA' 1",
            "'GRAD' inf",
            "'GRAD' nan",
            "'GRAD' 1,",
        ] {
            assert!(parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn explicit_font_features_override_variants() {
        let settings =
            FontFeatureSettings::parse("'tnum' on, \"liga\" off, 'ss01' 3, 'tnum' 0").unwrap();
        let variant = FontVariant::parse("small-caps tabular-nums").unwrap();
        assert_eq!(
            FontFeatureSettings::new(&[(*b"ss01", 3), (*b"tnum", 1), (*b"liga", 0), (*b"tnum", 0)]),
            Some(settings)
        );
        assert_eq!(settings.get(*b"tnum"), Some(0));
        assert_eq!(settings.get(*b"smcp"), None);
        assert_eq!(
            settings.effective(variant).collect::<Vec<_>>(),
            [(*b"smcp", 1), (*b"liga", 0), (*b"ss01", 3), (*b"tnum", 0)]
        );
        assert_eq!(FontFeatureSettings::parse(settings.css()), Some(settings));
        assert_eq!(
            FontFeatureSettings::parse("normal")
                .unwrap()
                .effective(variant)
                .count(),
            2
        );
        for invalid in [
            "",
            "liga",
            "'abc'",
            "'abcde'",
            "'éabc'",
            "'liga' -1",
            "'liga' 4294967296",
            "'liga',",
            "normal, 'liga'",
            "'liga' 1 2",
        ] {
            assert!(FontFeatureSettings::parse(invalid).is_none(), "{invalid}");
        }
        let base = crate::ResolvedTextStyle::default();
        let changed = base.inherit(&TextStyle {
            font_feature_settings: Some(settings),
            ..Default::default()
        });
        assert_eq!(
            changed.inherit(&TextStyle::default()).font_feature_settings,
            settings
        );
        assert_eq!(
            changed
                .inherit(&TextStyle {
                    font_feature_settings: Some(Default::default()),
                    ..Default::default()
                })
                .font_feature_settings,
            Default::default()
        );
    }

    #[test]
    fn feature_syntax_and_capacity() {
        let parse = FontFeatureSettings::parse;
        assert_eq!(parse(r#"'\6c iga' OFF"#), parse("'liga' 0"));
        assert_eq!(parse("'liga' ON"), parse("'liga'"));
        assert_eq!(parse(" NoRmAl "), FontFeatureSettings::new(&[]));
        assert_eq!(
            parse("'a_b1' +2"),
            FontFeatureSettings::new(&[(*b"a_b1", 2)])
        );
        assert_ne!(parse("'liga'"), parse("'LIGA'"));
        let escaped = parse(r#"'\73 s01' 2147483647"#).unwrap();
        assert_eq!(parse(escaped.css()), Some(escaped));
        assert_eq!(parse(" \t\r\n\x0c'liga'\t off"), parse("'liga' 0"));
        assert_eq!(parse("'li\\\r\nga\\\n' off"), parse("'liga' 0"));
        for invalid in [
            r#""a\"\\b" 2"#,
            "'a b1'",
            "'a,b1'",
            "'liga' 2147483648",
            "\u{a0}normal",
            "'liga'\u{a0}0",
            "'liga' 0,\u{b}'ss01'",
            "'li\nga'",
            "'liga' /* CSS comment */ off",
        ] {
            assert!(parse(invalid).is_none(), "{invalid:?}");
        }
        assert!(FontFeatureSettings::new(&[(*b"a b1", 1)]).is_none());
        assert!(FontFeatureSettings::new(&[(*b"liga", i32::MAX as u32 + 1)]).is_none());
        assert!(std::ptr::eq(
            FontFeatureSettings::default().css(),
            FontFeatureSettings::default().css()
        ));
        let eight = (0..8)
            .map(|i| format!("'ss{i:02}'"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse(&eight).is_some());
        assert!(parse(&format!("{eight}, 'ss00' 0")).is_some());
        let nine = parse(&format!("{eight}, 'ss08'")).unwrap();
        assert_eq!(nine.effective(FontVariant::default()).count(), 9);
        let equivalent = parse(nine.css()).unwrap();
        assert_eq!(nine, equivalent);
        assert!(std::ptr::eq(nine.css(), equivalent.css()));
        let mut many = (0..102)
            .map(|i| (format!("{i:04}").as_bytes().try_into().unwrap(), 1))
            .collect::<Vec<_>>();
        many[0].1 = 1_000_000;
        let boundary = FontFeatureSettings::new(&many).unwrap();
        assert_eq!(boundary.css().len(), 1024);
        assert_eq!(parse(boundary.css()), Some(boundary));
        many[0].1 = 10_000_000;
        assert!(FontFeatureSettings::new(&many).is_none());
        many.push((*b"0000", 1_000_000));
        assert_eq!(FontFeatureSettings::new(&many), Some(boundary));
        many[0].1 = 1;
        many[102] = (*b"0102", 1);
        assert!(FontFeatureSettings::new(&many).is_none());
        let compact = (0..103)
            .map(|i| format!("'{i:04}'"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(compact.len() < 1024);
        assert!(parse(&compact).is_none());
        assert!(parse(&format!("{}normal", " ".repeat(1024))).is_none());
        assert_eq!(std::mem::size_of::<FontFeatureSettings>(), 4);
    }

    #[test]
    fn font_variants() {
        let v = FontVariant::parse("small-caps tabular-nums").unwrap();
        assert_eq!(v.tags().collect::<Vec<_>>(), ["smcp", "tnum"]);
        assert!(FontVariant::parse("wide").is_none());
    }

    #[test]
    fn text_align_vertical_places_text_down_its_box() {
        let at = |v: &str| {
            let mut s = Style::default();
            s.set("textAlignVertical", StyleValue::Str(v)).unwrap();
            s.text.align_vertical
        };
        assert_eq!(at("top"), Some(percentage(0.0)));
        assert_eq!(at("center"), Some(percentage(0.5)));
        assert_eq!(at("bottom"), Some(percentage(1.0)));
        // `alignContent` is layout only.
        let mut s = Style::default();
        s.set("alignContent", StyleValue::Str("center")).unwrap();
        assert_eq!(s.text.align_vertical, None);
    }

    #[test]
    fn flex_shorthand() {
        // CSS's: grow, shrink and basis.
        let flex = |v: StyleValue<'_>| {
            let mut s = Style::default();
            s.set("flex", v).map(|()| {
                (
                    s.layout.flex_grow,
                    s.layout.flex_shrink,
                    s.layout.flex_basis,
                )
            })
        };
        let (n, t) = (StyleValue::Number, StyleValue::Str);
        let (zero, auto) = (Dimension::length(0.0), Dimension::auto());
        assert_eq!(flex(n(2.0)), Ok((2.0, 1.0, zero)));
        // `0` shrinks as CSS's does (React Native's did not).
        assert_eq!(flex(n(0.0)), Ok((0.0, 1.0, zero)));
        assert_eq!(flex(t("none")), Ok((0.0, 0.0, auto)));
        assert_eq!(flex(t("auto")), Ok((1.0, 1.0, auto)));
        assert_eq!(flex(t("initial")), Ok((0.0, 1.0, auto)));
        assert_eq!(flex(t("2 0 50%")), Ok((2.0, 0.0, Dimension::percent(0.5))));
        assert_eq!(flex(t("30px 2")), Ok((2.0, 1.0, Dimension::length(30.0))));
        assert_eq!(flex(t("1 0")), Ok((1.0, 0.0, zero)));
        assert_eq!(flex(t("0 0 0")), Ok((0.0, 0.0, zero)));
        assert_eq!(flex(StyleValue::Null), Ok((0.0, 0.0, auto)));
        // Negative factors (React Native's `flex: -1`) are no CSS.
        for v in [n(-1.0), t("-1"), t("1 -1"), t("1 2 3 4"), t("nope")] {
            assert_eq!(flex(v), Err(StyleError::InvalidValue), "{v:?}");
        }
    }

    #[test]
    fn flex_factors_are_not_negative() {
        // As the `flex` shorthand's: a negative factor is no CSS, and the
        // style keeps what it had.
        for key in ["flexGrow", "flexShrink"] {
            let mut s = Style::default();
            s.set(key, StyleValue::Number(2.0)).unwrap();
            for v in [-1.0, f32::NAN] {
                assert_eq!(
                    s.set(key, StyleValue::Number(v)),
                    Err(StyleError::InvalidValue),
                    "{key} {v}"
                );
            }
            assert_eq!(s.layout.flex_grow + s.layout.flex_shrink, 2.0, "{key}");
            s.set(key, StyleValue::Number(0.0)).unwrap();
        }
    }

    /// Every order of `decls`.
    fn permutations<T: Clone>(decls: &[T]) -> Vec<Vec<T>> {
        if decls.len() <= 1 {
            return vec![decls.to_vec()];
        }
        let mut out = Vec::new();
        for i in 0..decls.len() {
            let mut rest = decls.to_vec();
            let first = rest.remove(i);
            for mut tail in permutations(&rest) {
                tail.insert(0, first.clone());
                out.push(tail);
            }
        }
        out
    }

    /// Checks the style of one style object with `decls` in every order:
    /// as recorded, and replayed from the patch (over classes).
    fn in_any_order(decls: &[(&str, StyleValue<'_>)], check: impl Fn(&Style)) {
        for order in permutations(decls) {
            let mut style = Style::default();
            let mut patch = StylePatch::default();
            for &(key, value) in &order {
                patch.set(&mut style, key, value).unwrap();
            }
            let keys: Vec<_> = order.iter().map(|(k, _)| *k).collect();
            println!("{keys:?}");
            check(&style);
            let mut replayed = Style::default();
            patch.apply(&mut replayed);
            check(&replayed);
        }
    }

    #[test]
    fn border_longhands_override_the_shorthand_in_any_order() {
        use StyleValue::{Null, Number, Str};
        in_any_order(
            &[
                ("borderTopWidth", Number(5.0)),
                ("borderWidth", Number(2.0)),
                ("borderLeftColor", Str("red")),
                ("borderColor", Str("blue")),
            ],
            |s| {
                assert_eq!(
                    s.view.borders.widths.to_array().map(|w| w.0),
                    [5.0, 2.0, 2.0, 2.0]
                );
                assert_eq!(s.layout.border.top, LengthPercentage::length(5.0));
                assert_eq!(s.layout.border.left, LengthPercentage::length(2.0));
                let (red, blue) = (Color(0xff00_00ff), Color(0x0000_ffff));
                assert_eq!(s.view.borders.colors, [blue, blue, blue, red]);
            },
        );
        // A null longhand is unset: the shorthand shows.
        in_any_order(
            &[("borderTopWidth", Null), ("borderWidth", Number(2.0))],
            |s| assert_eq!(s.view.borders.widths.to_array().map(|w| w.0), [2.0; 4]),
        );
        // Without its shorthand, null still resets the longhand (a class's).
        let mut s = Style::default();
        s.set("borderTopWidth", Number(4.0)).unwrap();
        StylePatch::default()
            .set(&mut s, "borderTopWidth", Null)
            .unwrap();
        assert_eq!(s.view.borders.widths.top, Points::ZERO);
    }

    #[test]
    fn edge_longhands_override_their_shorthands_in_any_order() {
        use StyleValue::Number;
        let len = LengthPercentageAuto::length;
        in_any_order(
            &[
                ("marginTop", Number(1.0)),
                ("marginVertical", Number(2.0)),
                ("margin", Number(3.0)),
                ("marginLeft", Number(4.0)),
                ("marginHorizontal", Number(5.0)),
            ],
            |s| {
                let m = s.layout.margin;
                assert_eq!(
                    [m.top, m.bottom, m.left, m.right],
                    [len(1.0), len(2.0), len(4.0), len(5.0)]
                );
            },
        );
        let len = LengthPercentage::length;
        in_any_order(
            &[
                ("paddingRight", Number(1.0)),
                ("padding", Number(3.0)),
                ("paddingVertical", Number(2.0)),
            ],
            |s| {
                let p = s.layout.padding;
                assert_eq!(
                    [p.top, p.bottom, p.left, p.right],
                    [len(2.0), len(2.0), len(3.0), len(1.0)]
                );
            },
        );
        in_any_order(&[("rowGap", Number(4.0)), ("gap", Number(8.0))], |s| {
            assert_eq!(s.layout.gap.height, len(4.0));
            assert_eq!(s.layout.gap.width, len(8.0));
        });
    }

    #[test]
    fn flex_and_grid_longhands_override_their_shorthands_in_any_order() {
        use StyleValue::{Number, Str};
        in_any_order(&[("flexGrow", Number(2.0)), ("flex", Number(1.0))], |s| {
            assert_eq!(s.layout.flex_grow, 2.0);
            assert_eq!(s.layout.flex_shrink, 1.0);
            assert_eq!(s.layout.flex_basis, Dimension::length(0.0));
        });
        in_any_order(
            &[
                ("gridColumnStart", Number(2.0)),
                ("gridColumn", Str("1 / 4")),
            ],
            |s| {
                assert_eq!(
                    Some(&s.layout.grid_column.start),
                    grid::placement("2").as_ref()
                );
                assert_eq!(
                    Some(&s.layout.grid_column.end),
                    grid::placement("4").as_ref()
                );
            },
        );
    }

    #[test]
    fn outline_style_none_hides_the_outline_in_any_order() {
        use StyleValue::{Null, Number, Str};
        in_any_order(
            &[("outlineStyle", Str("none")), ("outlineWidth", Number(3.0))],
            |s| assert!(!s.view.outline.is_visible()),
        );
        in_any_order(
            &[
                ("outlineStyle", Str("dashed")),
                ("outlineWidth", Number(3.0)),
            ],
            |s| {
                assert_eq!(s.view.outline.width, px(3.0));
                assert_eq!(s.view.outline.style, BorderStyle::Dashed);
            },
        );
        // A later style (inline over classes) showing it again gets the
        // width back.
        let mut s = Style::default();
        s.set("outlineWidth", Number(3.0)).unwrap();
        s.set("outlineStyle", Str("none")).unwrap();
        s.set("outlineStyle", Null).unwrap();
        assert_eq!(s.view.outline.width, px(3.0));
    }

    #[test]
    fn border_style_none_hides_the_border_in_any_order() {
        use StyleValue::{Null, Number, Str};
        for none in ["none", "hidden"] {
            in_any_order(
                &[
                    ("borderStyle", Str(none)),
                    ("borderWidth", Number(3.0)),
                    ("borderTopWidth", Number(4.0)),
                    ("borderStartWidth", Number(5.0)),
                ],
                |s| {
                    assert!(!s.view.borders.is_visible());
                    assert_eq!(s.view.borders.widths.to_array(), [Points::ZERO; 4]);
                    assert_eq!(s.layout.border.top, LengthPercentage::length(0.0));
                    assert_eq!(s.layout.border.left, LengthPercentage::length(0.0));
                    assert_eq!(s.logical.border_width, [None; 2]);
                },
            );
        }
        // A later style showing it again gets the widths back.
        let mut s = Style::default();
        s.set("borderWidth", Number(3.0)).unwrap();
        s.set("borderEndWidth", Number(1.0)).unwrap();
        s.set("borderStyle", Str("none")).unwrap();
        s.set("borderStyle", Str("dashed")).unwrap();
        assert_eq!(s.view.borders.widths.to_array(), [px(3.0); 4]);
        assert_eq!(s.layout.border.right, LengthPercentage::length(3.0));
        assert_eq!(s.logical.border_width, [None, Some(px(1.0))]);
        assert_eq!(s.view.borders.style, BorderStyle::Dashed);
        s.set("borderStyle", Str("hidden")).unwrap();
        s.set("borderStyle", Null).unwrap();
        assert_eq!(s.view.borders.widths.to_array(), [px(3.0); 4]);
    }

    #[test]
    fn animation_keys_apply_in_any_order() {
        use StyleValue::{Number, Str};
        in_any_order(
            &[
                ("animationDuration", Number(500.0)),
                ("animationIterationCount", Number(2.0)),
                ("animationName", Str("spin")),
                ("animationDelay", Str("0.1s")),
                ("animationTimingFunction", Str("ease-in")),
                ("animationFrameRate", Number(30.0)),
            ],
            |s| {
                let a = s.view.animation.unwrap();
                assert_eq!(a.keyframes, Keyframes::Spin);
                assert_eq!(a.duration, 500.0);
                assert_eq!(a.iterations, Some(2));
                assert_eq!(a.delay, 100.0);
                assert_eq!(a.easing, [0.42, 0.0, 1.0, 1.0]);
                assert_eq!(a.frame_rate, Some(30.0));
            },
        );
        // Without a name nothing runs.
        in_any_order(&[("animationDuration", Number(500.0))], |s| {
            assert_eq!(s.view.animation, None)
        });
        // Over a running (class) animation, the values change it.
        let mut s = Style::default();
        s.set("animationName", Str("ping")).unwrap();
        s.set("animationDuration", Number(300.0)).unwrap();
        s.set("animationName", Str("spin")).unwrap();
        assert_eq!(s.view.animation.unwrap().duration, 300.0);
    }

    #[test]
    fn animation_frame_rate_asks_for_a_positive_rate() {
        use StyleValue::{Null, Number, Str};
        let mut s = Style::default();
        s.set("animationName", Str("spin")).unwrap();
        // Unset: the screen's highest.
        assert_eq!(s.view.animation.unwrap().frame_rate, None);
        s.set("animationFrameRate", Number(24.0)).unwrap();
        assert_eq!(s.view.animation.unwrap().frame_rate, Some(24.0));
        // Not a rate: none asked for.
        for hz in [0.0, -30.0, f32::INFINITY] {
            s.set("animationFrameRate", Number(hz)).unwrap();
            assert_eq!(s.view.animation.unwrap().frame_rate, None);
        }
        s.set("animationFrameRate", Number(30.0)).unwrap();
        s.set("animationFrameRate", Null).unwrap();
        assert_eq!(s.view.animation.unwrap().frame_rate, None);
        assert!(s.set("animationFrameRate", Str("30")).is_err());
    }

    #[test]
    fn transition_shorthand_rejects_partial_lists_and_longhands_override_all_tracks() {
        use StyleValue::Str;
        let mut style = Style::default();
        for invalid in [
            "opacity 1s,",
            "opacity 1s, invalid 30ms",
            "opacity 1s 2s 3s",
            "opacity transform 2s",
            "opacity ease linear",
            "opacity -1ms",
            "opacity 150ms linear -0.05s",
            "opacity 150ms, transform -2s",
        ] {
            assert!(style.set("transition", Str(invalid)).is_err(), "{invalid}");
        }
        style
            .set("transition", Str("opacity .1s, transform spring(620,36)"))
            .unwrap();
        style.set("transitionDelay", Str("25ms")).unwrap();
        style
            .set("transitionTimingFunction", Str("ease-out"))
            .unwrap();
        assert_eq!(style.view.transitions().count(), 2);
        for t in style.view.transitions() {
            assert_eq!(t.delay, 25.0);
            assert_eq!(t.easing, [0.0, 0.0, 0.58, 1.0]);
            assert!(t.spring.is_none());
        }
        style.set("transition", Str("none")).unwrap();
        assert_eq!(style.view.transitions().count(), 0);
        style.set("transitionDuration", Str("200ms")).unwrap();
        assert_eq!(style.view.transitions().count(), 0);
        style.set("transitionProperty", Str("opacity")).unwrap();
        assert_eq!(style.view.transitions().next().unwrap().duration, 200.0);
    }

    #[test]
    fn transition_keys_apply_in_any_order() {
        use StyleValue::{Number, Str};
        in_any_order(
            &[
                ("transitionDuration", Number(300.0)),
                ("transitionDelay", Number(50.0)),
                ("transitionTimingFunction", Str("linear")),
                ("transitionProperty", Str("opacity")),
            ],
            |s| {
                let t = s.view.transition.unwrap();
                assert_eq!(t.properties, TransitionProps(TransitionProps::OPACITY));
                assert_eq!(t.duration, 300.0);
                assert_eq!(t.delay, 50.0);
                assert_eq!(t.easing, [0.0, 0.0, 1.0, 1.0]);
                assert_eq!(t.spring, None);
            },
        );
    }

    #[test]
    fn transitions_take_a_spring_and_curves_that_overshoot() {
        use StyleValue::Str;
        let mut s = Style::default();
        s.set("transitionTimingFunction", Str("spring(620, 36)"))
            .unwrap();
        let t = s.view.transition.unwrap();
        let spring = t.spring.expect("a spring");
        assert_eq!(
            (spring.stiffness, spring.damping, spring.mass),
            (620.0, 36.0, 1.0)
        );
        // It times itself: about 380 ms whatever the duration says.
        assert!((t.run_ms() - 383.8).abs() < 1.0, "{}", t.run_ms());
        s.set("transitionTimingFunction", Str("spring(992, 45, 2)"))
            .unwrap();
        assert_eq!(s.view.transition.unwrap().spring.unwrap().mass, 2.0);
        for bad in [
            "spring(620)",
            "spring(620, 0)",
            "spring(-1, 36)",
            "spring(a, b)",
        ] {
            assert!(
                s.set("transitionTimingFunction", Str(bad)).is_err(),
                "{bad}"
            );
        }
        // Keyframes have no spring.
        assert!(
            s.set("animationTimingFunction", Str("spring(620, 36)"))
                .is_err()
        );
        // A Bézier's y past 0..1 is kept: it overshoots.
        s.set(
            "transitionTimingFunction",
            Str("cubic-bezier(0.3, 1.25, 0.6, 1)"),
        )
        .unwrap();
        let t = s.view.transition.unwrap();
        assert_eq!((t.easing, t.spring), ([0.3, 1.25, 0.6, 1.0], None));
        for bad in [
            "cubic-bezier(0.4, 0, , 0.2, 1)",
            "cubic-bezier(0.4, 0, 0.2, 1,)",
            "cubic-bezier(0.4, oops, 0, 0.2, 1)",
        ] {
            for key in ["transitionTimingFunction", "animationTimingFunction"] {
                assert!(s.set(key, Str(bad)).is_err(), "{key}: {bad}");
            }
        }
    }

    #[test]
    fn cubic_bezier_validates_x_control_points_in_unit_range() {
        use StyleValue::Str;
        let mut s = Style::default();
        s.set("animationName", Str("spin")).unwrap();
        // Boundary x1/x2 values (0 and 1) and overshooting y1/y2 values are valid.
        for (input, expected) in [
            ("cubic-bezier(0, 0, 1, 1)", [0.0, 0.0, 1.0, 1.0]),
            ("cubic-bezier(0, -0.5, 1, 1.5)", [0.0, -0.5, 1.0, 1.5]),
            (
                "cubic-bezier(0.3, 1.25, 0.6, -0.25)",
                [0.3, 1.25, 0.6, -0.25],
            ),
            ("cubic-bezier(1, 0, 0, 1)", [1.0, 0.0, 0.0, 1.0]),
        ] {
            s.set("transitionTimingFunction", Str(input)).unwrap();
            assert_eq!(s.view.transition.unwrap().easing, expected, "{input}");
            s.set("animationTimingFunction", Str(input)).unwrap();
            assert_eq!(s.view.animation.unwrap().easing, expected, "{input}");
        }
        // Per CSS Easing Functions Level 1 §2.2.1, x1 and x2 must lie in [0, 1],
        // and all control points must be finite numbers.
        for bad in [
            "cubic-bezier(-0.1, 0, 0.5, 1)",
            "cubic-bezier(1.5, 0, 0.5, 1)",
            "cubic-bezier(0.5, 0, -0.1, 1)",
            "cubic-bezier(0.5, 0, 1.5, 1)",
            "cubic-bezier(-0.5, 0, 1.5, 1)",
            "cubic-bezier(NaN, 0, 0.5, 1)",
            "cubic-bezier(0.5, 0, inf, 1)",
            "cubic-bezier(0.5, NaN, 0.5, 1)",
            "cubic-bezier(0.5, 0, 0.5, -inf)",
        ] {
            for key in ["transitionTimingFunction", "animationTimingFunction"] {
                assert!(s.set(key, Str(bad)).is_err(), "{key}: {bad}");
            }
        }
    }

    #[test]
    fn corner_radii_override_the_shorthand_in_any_order() {
        let mut s = Style::default();
        s.set("borderTopLeftRadius", StyleValue::Number(4.0))
            .unwrap();
        s.set("borderRadius", StyleValue::Number(10.0)).unwrap();
        let r = s.view.radii();
        assert_eq!(r.to_array(), [px(4.0), px(10.0), px(10.0), px(10.0)]);
        assert_eq!(r.shared(), None);
        s.set("borderTopLeftRadius", StyleValue::Null).unwrap();
        assert_eq!(s.view.radii().shared(), Some(px(10.0)));
    }

    #[test]
    fn shared_radius_ignores_square_corners() {
        let r = CornerRadii {
            top_left: px(12.0),
            top_right: px(12.0),
            ..CornerRadii::default()
        };
        assert_eq!(r.shared(), Some(px(12.0)));
        assert_eq!(CornerRadii::default().shared(), Some(px(0.0)));
        assert!(CornerRadii::default().is_zero());
    }

    #[test]
    fn radii_fit_the_box() {
        // 100 + 300 on a 200 wide box: everything scales by 0.5.
        let r = CornerRadii {
            top_left: px(100.0),
            top_right: px(300.0),
            bottom_right: px(0.0),
            bottom_left: px(0.0),
            continuous: false,
        }
        .fit(size(px(200.0), px(1000.0)));
        assert_eq!(r.to_array(), [px(50.0), px(150.0), px(0.0), px(0.0)]);
        let fits = CornerRadii::all(px(10.0));
        assert_eq!(fits.fit(size(px(100.0), px(100.0))), fits);
        assert_eq!(fits.inset(px(4.0)), CornerRadii::all(px(6.0)));
        assert_eq!(fits.inset(px(40.0)), CornerRadii::all(px(0.0)));
    }

    #[test]
    fn a_replayed_flex_display_keeps_its_row() {
        // A Rust component's host replays an app's style with `push`.
        let mut first = Style::default();
        let mut patch = StylePatch::default();
        patch
            .set(&mut first, "display", StyleValue::Str("flex"))
            .unwrap();
        let mut style = Style::default();
        let mut replayed = StylePatch::default();
        for decl in patch.decls() {
            replayed.push(&mut style, decl.clone()).unwrap();
        }
        assert_eq!(style.layout.flex_direction, FlexDirection::Row);
        // A width with its own side's color reads no text color.
        let mut patch = StylePatch::default();
        patch
            .set(&mut first, "borderBottomWidth", StyleValue::Number(1.0))
            .unwrap();
        assert!(patch.reads_current_color());
        patch
            .set(&mut first, "borderBottomColor", StyleValue::Str("#eee"))
            .unwrap();
        assert!(!patch.reads_current_color());
    }

    #[test]
    fn current_color_written_out_is_the_text_color() {
        let text = Color(0x1234_56ff);
        let mut s = Style::default();
        let mut patch = StylePatch::default();
        for (key, value) in [
            ("backgroundColor", "currentColor"),
            ("borderColor", "CurrentColor"),
            // A later value wins over `currentColor`.
            ("borderTopColor", "red"),
            ("outlineColor", "currentcolor"),
            ("textDecorationColor", "currentColor"),
            ("boxShadow", "0 2px 4px currentColor"),
            ("textShadow", "0 1px 2px currentColor"),
        ] {
            patch.set(&mut s, key, StyleValue::Str(value)).unwrap();
        }
        assert!(patch.reads_current_color());
        s.apply_current_color(text);
        assert_eq!(s.view.background_color, text);
        assert_eq!(
            s.view.borders.colors,
            [Color(0xff00_00ff), text, text, text]
        );
        assert_eq!(s.view.outline.color, text);
        assert_eq!(s.text.decoration_color, Some(text));
        assert_eq!(s.view.effects.as_ref().unwrap().box_shadows[0].color, text);
        assert_eq!(s.text.shadow_color, Some(text));
        // And `currentColor` wins over an earlier value.
        let mut s = Style::default();
        s.set("backgroundColor", StyleValue::Str("red")).unwrap();
        s.set("backgroundColor", StyleValue::Str("currentColor"))
            .unwrap();
        s.apply_current_color(text);
        assert_eq!(s.view.background_color, text);
        // `color: currentColor` is the inherited color.
        s.set("color", StyleValue::Str("red")).unwrap();
        s.set("color", StyleValue::Str("currentColor")).unwrap();
        assert_eq!(s.text.color, None);
        // Where nothing fills it in, it is no color: rejected, never black.
        assert_eq!(
            s.set("glassTintColor", StyleValue::Str("currentColor")),
            Err(StyleError::InvalidValue)
        );
        // A template image's tint follows the text color, like an
        // inline SVG's `fill: currentColor` (#5077).
        s.set("tintColor", StyleValue::Str("currentColor")).unwrap();
        s.apply_current_color(text);
        assert_eq!(s.view.tint_color, Some(text));
        assert_eq!(crate::css::box_shadows("0 2px 4px currentColor"), None);
    }

    #[test]
    fn current_color_inside_values_is_the_text_color() {
        let text = Color(0x1234_56ff);
        let close = |a: Color, b: u32| {
            (0..4).all(|i| ((a.0 >> (i * 8)) & 0xff).abs_diff((b >> (i * 8)) & 0xff) <= 1)
        };
        let mut s = Style::default();
        let mut set = |key: &str, value: &str| s.set(key, StyleValue::Str(value));
        set("backgroundImage", "linear-gradient(currentColor, #ffffff)").unwrap();
        // CSS: a `drop-shadow()` without a color is the text color's too.
        set(
            "filter",
            "drop-shadow(0 1px 2px) drop-shadow(0 1px 2px CurrentColor) drop-shadow(0 1px 2px red)",
        )
        .unwrap();
        set(
            "boxShadow",
            "0 1px 2px color-mix(in srgb, currentColor 50%, transparent)",
        )
        .unwrap();
        set(
            "backgroundColor",
            "color-mix(in srgb, currentColor, #ffffff)",
        )
        .unwrap();
        // Checked with a stand-in color: a wrong value is rejected now.
        assert_eq!(
            set("maskImage", "linear-gradient(nope(currentColor), red)"),
            Err(StyleError::InvalidValue)
        );
        // `color` takes it alone only (the inherited color).
        assert_eq!(
            set("color", "color-mix(in srgb, currentColor, red)"),
            Err(StyleError::InvalidValue)
        );
        s.apply_current_color(text);
        let effects = s.view.effects.as_ref().unwrap();
        assert_eq!(effects.background_images[0].stops[0].color, text);
        let shadow_colors: Vec<Color> = effects
            .filters
            .iter()
            .map(|f| match f {
                Filter::DropShadow { color, .. } => *color,
                _ => Color::TRANSPARENT,
            })
            .collect();
        assert_eq!(shadow_colors, [text, text, Color(0xff00_00ff)]);
        assert!(close(effects.box_shadows[0].color, 0x1234_5680));
        assert!(
            close(s.view.background_color, 0x899a_abff),
            "{:x}",
            s.view.background_color.0
        );
        // A style with a `drop-shadow()` that names no color reads it.
        let mut patch = StylePatch::default();
        let mut styled = Style::default();
        patch
            .set(
                &mut styled,
                "filter",
                StyleValue::Str("drop-shadow(0 1px 2px)"),
            )
            .unwrap();
        assert!(patch.reads_current_color());
        // A later value replaces one that waits for the color.
        s.set("backgroundImage", StyleValue::Str("none")).unwrap();
        s.apply_current_color(text);
        assert!(
            s.view
                .effects
                .as_ref()
                .unwrap()
                .background_images
                .is_empty()
        );
    }

    #[test]
    fn box_shadows_take_any_css_color() {
        // A color expression of the app's (`color-mix()`) is one word of the
        // layer.
        let mut s = Style::default();
        s.set(
            "boxShadow",
            StyleValue::Str("0 6px 18px color-mix(in srgb, #00ff00 50%, transparent)"),
        )
        .unwrap();
        let layer = s.view.effects.as_ref().unwrap().box_shadows[0];
        assert_eq!((layer.offset_y, layer.blur), (px(6.0), px(18.0)));
        assert_eq!(layer.color.0 >> 8, 0x00ff00);
        assert!(
            (0x7e..=0x81).contains(&(layer.color.0 & 0xff)),
            "{:x}",
            layer.color.0
        );
    }

    #[test]
    fn text_shadows_are_css() {
        // The widest layer stands for all, as the classes' does.
        let mut s = Style::default();
        s.set(
            "textShadow",
            StyleValue::Str("0 1px 1px rgb(0 0 0 / 0.2), 2px 3px 6px red"),
        )
        .unwrap();
        assert_eq!(s.text.shadow_radius, Some(px(6.0)));
        assert_eq!(s.text.shadow_offset, Some(point(px(2.0), px(3.0))));
        assert_eq!(s.text.shadow_color, Color::parse("red"));
        // A layer without a color is the text color, filled in once known.
        s.set("textShadow", StyleValue::Str("0 1px 2px")).unwrap();
        s.apply_current_color(Color(0x1234_56ff));
        assert_eq!(s.text.shadow_color, Some(Color(0x1234_56ff)));
        assert_eq!(
            s.set("textShadow", StyleValue::Str("inset 0 1px red")),
            Err(StyleError::InvalidValue)
        );
        assert_eq!(
            s.set("textShadow", StyleValue::Str("0 1px 2px 0px red")),
            Err(StyleError::InvalidValue)
        );
        assert_eq!(
            s.set("textShadow", StyleValue::Str("0 1px -2px red")),
            Err(StyleError::InvalidValue)
        );
        s.set("textShadow", StyleValue::Str("none")).unwrap();
        assert_eq!(s.text.shadow_radius, None);
    }

    #[test]
    fn filters_reject_negative_arguments_and_invalid_drop_shadow() {
        let mut s = Style::default();
        for key in ["filter", "backdropFilter"] {
            for bad in [
                "blur(-4px)",
                "brightness(-1)",
                "contrast(-0.5)",
                "grayscale(-0.5)",
                "invert(-10%)",
                "opacity(-0.2)",
                "saturate(-2)",
                "sepia(-1)",
                "drop-shadow(inset 2px 2px 4px red)",
                "drop-shadow(2px 2px 4px 0px red)",
                "drop-shadow(2px 2px -4px red)",
            ] {
                assert_eq!(
                    s.set(key, StyleValue::Str(bad)),
                    Err(StyleError::InvalidValue),
                    "{key}: {bad}"
                );
            }
            s.set(key, StyleValue::Str("hue-rotate(-90deg)")).unwrap();
        }
    }

    #[test]
    fn text_styles_parse() {
        let mut s = Style::default();
        s.set("fontFamily", StyleValue::Str("Inter")).unwrap();
        s.set("fontStyle", StyleValue::Str("italic")).unwrap();
        s.set(
            "textDecorationLine",
            StyleValue::Str("underline line-through"),
        )
        .unwrap();
        s.set("textTransform", StyleValue::Str("capitalize"))
            .unwrap();
        assert_eq!(s.text.font_family, Some(FontFamily::new("Inter")));
        assert_eq!(&*s.text.font_family.unwrap().name(), "Inter");
        assert_eq!(s.text.italic, Some(true));
        assert_eq!(
            s.text.decoration,
            Some(TextDecoration {
                underline: true,
                line_through: true
            })
        );
        assert_eq!(
            TextTransform::Capitalize.apply("hello wörld-x  ünd"),
            "Hello Wörld-X  Ünd"
        );
        assert_eq!(
            s.set("fontStyle", StyleValue::Str("oblique")),
            Err(StyleError::InvalidValue)
        );
    }

    /// The results are Chrome's.
    #[test]
    fn capitalize_starts_words_where_browsers_do() {
        for (text, shown) in [
            ("hello big-world it's 3rd", "Hello Big-World It's 3rd"),
            (
                "o'neil o\u{2019}neil co-op's",
                "O'neil O\u{2019}neil Co-Op's",
            ),
            ("a/b c.d e_f g:h", "A/B C.D E_f G:H"),
            ("_foo __foo -_x 1_a", "_Foo __Foo -_X 1_a"),
            (
                "(paren) \"quote\" \u{2018}single\u{2019}",
                "(Paren) \"Quote\" \u{2018}Single\u{2019}",
            ),
            ("1st x3y 24/7a 3d-print", "1st X3y 24/7a 3d-Print"),
            (
                "foo\u{2013}bar foo\u{2014}bar a\u{2026}b",
                "Foo\u{2013}Bar Foo\u{2014}Bar A\u{2026}B",
            ),
            ("école ßtraße ﬁn", "École Sstraße Fin"),
            ("e\u{301}cole cafe\u{301}s", "E\u{301}cole Cafe\u{301}s"),
            (
                "a\u{A0}b a\u{200B}b a\u{AD}b",
                "A\u{A0}B A\u{200B}B A\u{AD}b",
            ),
            ("@name #tag $x &y +z -x --y", "@Name #Tag $X &Y +Z -X --Y"),
            ("你好world 中a", "你好World 中A"),
            (
                "a🙂b x\u{B7}y x\u{2022}y ab''cd",
                "A🙂B X\u{B7}y X\u{2022}Y Ab''Cd",
            ),
        ] {
            assert_eq!(TextTransform::Capitalize.apply(text), shown);
        }
    }

    #[test]
    fn background_clip_text_parses() {
        let mut s = Style::default();
        s.set("backgroundClip", StyleValue::Str("text")).unwrap();
        assert!(s.view.effects.as_ref().unwrap().background_clip_text);
        s.set("backgroundClip", StyleValue::Str("border-box"))
            .unwrap();
        assert!(
            s.view
                .effects
                .as_ref()
                .is_none_or(|e| !e.background_clip_text)
        );
        s.set("backgroundClip", StyleValue::Str("text")).unwrap();
        s.set("backgroundClip", StyleValue::Null).unwrap();
        assert!(
            s.view
                .effects
                .as_ref()
                .is_none_or(|e| !e.background_clip_text)
        );
        assert!(s.set("backgroundClip", StyleValue::Str("padding")).is_err());
    }

    #[test]
    fn mask_image_parses() {
        let mut s = Style::default();
        assert!(s.view.effects.is_none());
        s.set(
            "maskImage",
            StyleValue::Str("linear-gradient(black 70%, transparent)"),
        )
        .unwrap();
        let masks = &s.view.effects.as_ref().unwrap().mask_images;
        assert_eq!(masks.len(), 1);
        // `none`, and the null of a style that was taken off, both clear it.
        s.set("maskImage", StyleValue::Str("none")).unwrap();
        assert!(
            s.view
                .effects
                .as_ref()
                .is_none_or(|e| e.mask_images.is_empty())
        );
        s.set(
            "maskImage",
            StyleValue::Str("linear-gradient(black, transparent)"),
        )
        .unwrap();
        s.set("maskImage", StyleValue::Null).unwrap();
        assert!(
            s.view
                .effects
                .as_ref()
                .is_none_or(|e| e.mask_images.is_empty())
        );
        assert_eq!(
            s.set("maskImage", StyleValue::Str("url(a.png)")),
            Err(StyleError::InvalidValue)
        );
    }

    #[test]
    fn clip_path_parses_css_inset_shapes() {
        use crate::geometry::{Corners, Edges, px};
        let clip = |v: &str| {
            let mut s = Style::default();
            s.set("clipPath", StyleValue::Str(v))
                .map(|()| match s.view.clip_path() {
                    Some(ClipPath::Inset(inset)) => Some(*inset),
                    None => None,
                    other => panic!("not an inset: {other:?}"),
                })
        };
        let insets = |c: crate::ClipInset| (c.offsets, c.fractions.map(|f| f.0), c.radii);
        // One to four edges as `margin` takes them, lengths and percentages.
        assert_eq!(
            insets(clip("inset(10px)").unwrap().unwrap()),
            (Edges::all(px(10.0)), Edges::all(0.0), Corners::all(px(0.0)))
        );
        assert_eq!(
            insets(clip("inset(1px 2px 3px 4px round 5px)").unwrap().unwrap()),
            (
                Edges::from([px(1.0), px(2.0), px(3.0), px(4.0)]),
                Edges::all(0.0),
                Corners::all(px(5.0))
            )
        );
        assert_eq!(
            insets(clip("inset(0 0 100% 100% round 12px)").unwrap().unwrap()),
            (
                Edges::all(px(0.0)),
                Edges::from([0.0, 0.0, 1.0, 1.0]),
                Corners::all(px(12.0))
            )
        );
        assert_eq!(
            insets(clip("inset(10% 4px)").unwrap().unwrap()),
            (
                Edges::from([px(0.0), px(4.0), px(0.0), px(4.0)]),
                Edges::from([0.1, 0.0, 0.1, 0.0]),
                Corners::all(px(0.0))
            )
        );
        assert_eq!(
            insets(clip("inset(1px 2px 3px)").unwrap().unwrap()).0,
            Edges::from([px(1.0), px(2.0), px(3.0), px(2.0)])
        );
        // Radii spread from the top left as `border-radius` spreads them.
        let radii = |v: &str| clip(v).unwrap().unwrap().radii.to_array();
        assert_eq!(
            radii("inset(0 round 1px 2px)"),
            [1.0, 2.0, 1.0, 2.0].map(px)
        );
        assert_eq!(
            radii("inset(0 round 1px 2px 3px)"),
            [1.0, 2.0, 3.0, 2.0].map(px)
        );
        assert_eq!(
            radii("inset(0 round 1px 2px 3px 4px)"),
            [1.0, 2.0, 3.0, 4.0].map(px)
        );
        // Negative edges reach outside the box.
        assert_eq!(clip("inset(-8px)").unwrap().unwrap().offsets.top, px(-8.0));
        // `none` and null clear it.
        assert_eq!(clip("none"), Ok(None));
        let mut s = Style::default();
        s.set("clipPath", StyleValue::Str("inset(4px)")).unwrap();
        s.set("clipPath", StyleValue::Null).unwrap();
        assert!(s.view.clip_path().is_none());
        assert!(s.view.effects.is_none());
        // Other shapes and forms NSH does not draw are rejected.
        for bad in [
            "inset()",
            "inset(1px 2px 3px 4px 5px)",
            "inset(1px round)",
            "inset(round 4px)",
            "inset(1px round 10%)",
            "inset(1px round -2px)",
            "inset(1px round 2px / 4px)",
            "inset(1px",
            "inset(red)",
            "circle(10px)",
            "inset(calc(1px + ))",
            "inset(calc(100% -8px))",
            "inset(1px round calc(1px + 1px))",
            "url(#clip)",
        ] {
            assert_eq!(clip(bad), Err(StyleError::InvalidValue), "{bad}");
        }
    }

    #[test]
    fn clip_path_parses_css_polygons_and_calc() {
        use crate::{canvas::FillRule, geometry::px};
        let clip = |v: &str| {
            let mut s = Style::default();
            s.set("clipPath", StyleValue::Str(v))
                .map(|()| s.view.clip_path().cloned().unwrap())
        };
        // Each point as (x points, x fraction, y points, y fraction).
        let polygon = |v: &str| match clip(v).unwrap_or_else(|e| panic!("{v}: {e:?}")) {
            ClipPath::Polygon { fill_rule, points } => {
                let points: Vec<_> = points
                    .iter()
                    .map(|(f, o)| (o.x.0, f.x.0, o.y.0, f.y.0))
                    .collect();
                (fill_rule, points)
            }
            other => panic!("not a polygon: {other:?}"),
        };
        assert_eq!(
            polygon("polygon(0 0, calc(100% - 16px) 0, 100% 1rem, 50% 8px)"),
            (
                FillRule::NonZero,
                vec![
                    (0.0, 0.0, 0.0, 0.0),
                    (-16.0, 1.0, 0.0, 0.0),
                    (0.0, 1.0, 16.0, 0.0),
                    (0.0, 0.5, 8.0, 0.0),
                ]
            )
        );
        assert_eq!(polygon("polygon(nonzero, 1px 2px)").0, FillRule::NonZero);
        assert_eq!(
            polygon("polygon( evenodd , 1px 2px )"),
            (FillRule::EvenOdd, vec![(1.0, 0.0, 2.0, 0.0)])
        );
        // `calc()` as CSS computes it.
        for (calc, points, fraction) in [
            ("calc(100% - 16px)", -16.0, 1.0),
            ("calc( 16px + 50% )", 16.0, 0.5),
            ("calc((100% - 2rem) / 2)", -16.0, 0.5),
            ("calc(2 * 8px + 100%/4)", 16.0, 0.25),
            ("calc(8px * (1 + 2))", 24.0, 0.0),
            ("calc(100% - calc(4px + 4px) - -2px)", -6.0, 1.0),
            ("calc(8px)", 8.0, 0.0),
        ] {
            let (_, p) = polygon(&format!("polygon({calc} 0)"));
            assert_eq!(p, [(points, fraction, 0.0, 0.0)], "{calc}");
        }
        // `inset()` takes the same lengths.
        let Ok(ClipPath::Inset(inset)) = clip("inset(calc(50% - 8px) 0 round 4px)") else {
            panic!("no inset");
        };
        assert_eq!(inset.offsets.top, px(-8.0));
        assert_eq!(inset.fractions.top.0, 0.5);
        assert_eq!(inset.radii.top_left, px(4.0));
        let deep = format!("polygon(calc({}1px{}) 0)", "(".repeat(99), ")".repeat(99));
        for bad in [
            "polygon()",
            "polygon(evenodd)",
            "polygon(evenodd 0 0, 1px 1px)",
            "polygon(oddeven, 0 0)",
            "polygon(0 0, 1px)",
            "polygon(0 0 0)",
            "polygon(0 0,)",
            "polygon(0 0",
            "polygon(0 0) extra",
            "polygon(calc(100%-16px) 0)",
            "polygon(calc(100% -16px) 0)",
            "polygon(calc(100% - 16) 0)",
            "polygon(calc(8px * 2px) 0)",
            "polygon(calc(2 / 8px) 0)",
            "polygon(calc(8px / 0) 0)",
            "polygon(calc(8px +) 0)",
            "polygon(calc(2) 0)",
            "polygon(calc() 0)",
            "polygon(calc(8px)) 0)",
            "polygon(calc(8vw) 0)",
            deep.as_str(),
        ] {
            assert_eq!(clip(bad), Err(StyleError::InvalidValue), "{bad}");
        }
    }

    #[test]
    fn clip_path_and_mask_transition_as_their_own_properties() {
        let props = |v: &str| {
            let mut s = Style::default();
            s.set("transitionProperty", StyleValue::Str(v)).unwrap();
            s.view.transition.unwrap().properties
        };
        assert_eq!(props("clip-path").0, TransitionProps::CLIP_PATH);
        assert_eq!(props("clipPath").0, TransitionProps::CLIP_PATH);
        assert!(props("all").has(TransitionProps::CLIP_PATH));
        assert!(!props("border-radius").has(TransitionProps::CLIP_PATH));
        assert_eq!(props("mask-image").0, TransitionProps::MASK);
        assert_eq!(props("maskImage").0, TransitionProps::MASK);
        assert!(props("all").has(TransitionProps::MASK));
        assert!(!props("clip-path").has(TransitionProps::MASK));
        assert_eq!(props("filter").0, TransitionProps::FILTER);
        assert!(props("all").has(TransitionProps::FILTER));
        assert!(!props("opacity").has(TransitionProps::FILTER));
    }

    #[test]
    fn glass_tint_color_parses_and_clears() {
        let mut s = Style::default();
        assert_eq!(s.view.glass_tint_color, None);
        s.set("glassTintColor", StyleValue::Str("#ff0000")).unwrap();
        assert_eq!(s.view.glass_tint_color, Some(Color(0xff00_00ff)));
        s.set(
            "glassTintColor",
            StyleValue::Str("color-mix(in srgb, #00ff00 50%, transparent)"),
        )
        .unwrap();
        assert!(s.view.glass_tint_color.is_some());
        s.set("glassTintColor", StyleValue::Null).unwrap();
        assert_eq!(s.view.glass_tint_color, None);
        assert_eq!(
            s.set("glassTintColor", StyleValue::Number(1.0)),
            Err(StyleError::InvalidValue)
        );
    }

    #[test]
    fn glass_effect_parses() {
        let mut s = Style::default();
        assert_eq!(s.view.glass_effect, GlassEffect::None);
        s.set("glassEffect", StyleValue::Str("regular")).unwrap();
        assert_eq!(s.view.glass_effect, GlassEffect::Regular);
        s.set("glassEffect", StyleValue::Str("clear")).unwrap();
        assert_eq!(s.view.glass_effect, GlassEffect::Clear);
        // `none`, and the null of a style that was taken off, both clear it.
        s.set("glassEffect", StyleValue::Str("none")).unwrap();
        assert_eq!(s.view.glass_effect, GlassEffect::None);
        s.set("glassEffect", StyleValue::Str("clear")).unwrap();
        s.set("glassEffect", StyleValue::Null).unwrap();
        assert_eq!(s.view.glass_effect, GlassEffect::None);
        assert_eq!(
            s.set("glassEffect", StyleValue::Str("frosted")),
            Err(StyleError::InvalidValue)
        );
        assert_eq!(
            s.set("glassEffect", StyleValue::Number(1.0)),
            Err(StyleError::InvalidValue)
        );
    }

    #[test]
    fn glass_effect_interactive_parses_and_resets() {
        let mut s = Style::default();
        assert!(!s.view.glass_interactive);
        s.set("glassEffect", StyleValue::Str("regular interactive"))
            .unwrap();
        assert_eq!(s.view.glass_effect, GlassEffect::Regular);
        assert!(s.view.glass_interactive);
        s.set("glassEffect", StyleValue::Str("clear  interactive"))
            .unwrap();
        assert_eq!(s.view.glass_effect, GlassEffect::Clear);
        assert!(s.view.glass_interactive);
        // The plain material, `none` and null all turn it off.
        s.set("glassEffect", StyleValue::Str("clear")).unwrap();
        assert!(!s.view.glass_interactive);
        s.set("glassEffect", StyleValue::Str("regular interactive"))
            .unwrap();
        s.set("glassEffect", StyleValue::Null).unwrap();
        assert_eq!(s.view.glass_effect, GlassEffect::None);
        assert!(!s.view.glass_interactive);
        for bad in [
            "none interactive",
            "interactive",
            "interactive regular",
            "regular interactive interactive",
            "regular pressed",
        ] {
            assert_eq!(
                s.set("glassEffect", StyleValue::Str(bad)),
                Err(StyleError::InvalidValue),
                "{bad}"
            );
        }
    }

    #[test]
    fn image_rendering_parses() {
        let mut s = Style::default();
        assert_eq!(s.view.image_rendering, ImageRendering::Auto);
        s.set("imageRendering", StyleValue::Str("pixelated"))
            .unwrap();
        assert!(s.view.image_rendering.is_pixelated());
        s.set("imageRendering", StyleValue::Str("auto")).unwrap();
        assert_eq!(s.view.image_rendering, ImageRendering::Auto);
        s.set("imageRendering", StyleValue::Str("pixelated"))
            .unwrap();
        s.set("imageRendering", StyleValue::Null).unwrap();
        assert_eq!(s.view.image_rendering, ImageRendering::Auto);
        // CSS values NSH does not draw are rejected, not reinterpreted.
        for bad in ["crisp-edges", "smooth", "high-quality", "optimizeSpeed"] {
            assert_eq!(
                s.set("imageRendering", StyleValue::Str(bad)),
                Err(StyleError::InvalidValue),
                "{bad}"
            );
        }
    }

    #[test]
    fn rejects_bad_values() {
        let mut s = Style::default();
        assert_eq!(
            s.set("width", StyleValue::Str("wide")),
            Err(StyleError::InvalidValue)
        );
        assert_eq!(
            s.set("nope", StyleValue::Number(1.0)),
            Err(StyleError::UnknownProperty)
        );
        s.set("width", StyleValue::Str("50%")).unwrap();
        assert_eq!(s.layout.size.width, Dimension::percent(0.5));
    }

    #[test]
    fn percentages_must_be_finite() {
        // Rust's float parser reads `inf` and `NaN`; CSS has no such numbers.
        for bad in ["NaN%", "inf%", "-inf%", "infinity%", "1e40%"] {
            for key in ["width", "maxHeight", "left", "marginTop", "padding", "gap"] {
                assert_eq!(
                    Style::default().set(key, StyleValue::Str(bad)),
                    Err(StyleError::InvalidValue),
                    "{key}: {bad}"
                );
            }
        }
    }

    #[test]
    fn logical_and_physical_cascade_and_deferred_current_color() {
        use StyleValue::{Number, Str};

        let resolve = |s: &Style, rtl: bool| {
            let mut layout = s.layout.clone();
            let mut view = s.view.clone();
            let mut env = s.pending.env;
            apply_direction(
                &mut layout,
                &mut view,
                &s.logical,
                &s.pending.logical_overrides,
                Some(&mut env),
                rtl,
            );
            (layout, view, env)
        };

        // Interleaved marginStart -> marginLeft -> marginEnd:
        // LTR: start->left blocked by marginLeft (8), end->right applies (32).
        // RTL: start->right applies (16), end->left applies (32, came after marginLeft).
        let mut s = Style::default();
        s.set("marginStart", Number(16.0)).unwrap();
        s.set("marginLeft", Number(8.0)).unwrap();
        s.set("marginEnd", Number(32.0)).unwrap();
        let (ltr, _, _) = resolve(&s, false);
        let (rtl, _, _) = resolve(&s, true);
        assert_eq!(
            (ltr.margin.left, ltr.margin.right),
            (
                LengthPercentageAuto::length(8.0),
                LengthPercentageAuto::length(32.0)
            )
        );
        assert_eq!(
            (rtl.margin.left, rtl.margin.right),
            (
                LengthPercentageAuto::length(32.0),
                LengthPercentageAuto::length(16.0)
            )
        );

        // Inset start/left and end/right: colliding side yields to later physical write,
        // non-colliding side stays intact in the opposite direction.
        let mut s = Style::default();
        s.set("start", Number(20.0)).unwrap();
        s.set("left", Number(4.0)).unwrap();
        let (ltr, _, _) = resolve(&s, false);
        let (rtl, _, _) = resolve(&s, true);
        assert_eq!(
            (ltr.inset.left, ltr.inset.right),
            (
                LengthPercentageAuto::length(4.0),
                LengthPercentageAuto::auto()
            )
        );
        assert_eq!(
            (rtl.inset.left, rtl.inset.right),
            (
                LengthPercentageAuto::length(4.0),
                LengthPercentageAuto::length(20.0)
            )
        );

        let mut s = Style::default();
        s.set("end", Number(30.0)).unwrap();
        s.set("right", Number(6.0)).unwrap();
        let (ltr, _, _) = resolve(&s, false);
        let (rtl, _, _) = resolve(&s, true);
        assert_eq!(
            (ltr.inset.left, ltr.inset.right),
            (
                LengthPercentageAuto::auto(),
                LengthPercentageAuto::length(6.0)
            )
        );
        assert_eq!(
            (rtl.inset.left, rtl.inset.right),
            (
                LengthPercentageAuto::length(30.0),
                LengthPercentageAuto::length(6.0)
            )
        );

        // Border widths preserve logical/physical override across borderStyle none -> solid.
        let mut s = Style::default();
        s.set("borderStartWidth", Number(5.0)).unwrap();
        s.set("borderLeftWidth", Number(2.0)).unwrap();
        s.set("borderStyle", Str("none")).unwrap();
        s.set("borderStyle", Str("solid")).unwrap();
        let (_, ltr_v, _) = resolve(&s, false);
        let (_, rtl_v, _) = resolve(&s, true);
        assert_eq!(
            ltr_v.borders.widths.to_array(),
            [px(0.0), px(0.0), px(0.0), px(2.0)]
        );
        assert_eq!(
            rtl_v.borders.widths.to_array(),
            [px(0.0), px(5.0), px(0.0), px(2.0)]
        );

        // Deferred `color-mix(currentColor, ...)` preserves cascade order on both sides.
        let text = Color(0x0080_00ff);
        let red = Color::parse("red").unwrap();
        let blue = Color::parse("blue").unwrap();
        let mut s = Style::default();
        s.set(
            "borderStartColor",
            Str("color-mix(in srgb, currentColor, #ffffff)"),
        )
        .unwrap();
        s.set("borderLeftColor", Str("red")).unwrap();
        s.apply_current_color(text);
        let (_, ltr_v, _) = resolve(&s, false);
        let (_, rtl_v, _) = resolve(&s, true);
        assert_eq!(ltr_v.borders.colors[3], red);
        assert_eq!(rtl_v.borders.colors[3], red);
        assert_ne!(rtl_v.borders.colors[1], Color::BLACK);
        assert_ne!(rtl_v.borders.colors[1], red);

        // Shorthand `borderColor` drops stale deferred `borderStartColor`.
        s.set("borderColor", Str("blue")).unwrap();
        s.apply_current_color(text);
        let (_, ltr_v, _) = resolve(&s, false);
        let (_, rtl_v, _) = resolve(&s, true);
        assert_eq!(ltr_v.borders.colors, [blue; 4]);
        assert_eq!(rtl_v.borders.colors, [blue; 4]);

        // Plain `borderColor: currentColor` does not spuriously populate `logical.border_color`,
        // yet still overrides an earlier `borderStartColor`.
        let mut plain = Style::default();
        plain.set("borderColor", Str("currentColor")).unwrap();
        plain.apply_current_color(text);
        assert!(plain.logical.is_empty());
        assert_eq!(plain.view.borders.colors, [text; 4]);

        let mut over = Style::default();
        over.set("borderStartColor", Str("red")).unwrap();
        over.set("borderColor", Str("currentColor")).unwrap();
        over.apply_current_color(text);
        let (_, ltr_v, _) = resolve(&over, false);
        let (_, rtl_v, _) = resolve(&over, true);
        assert_eq!(ltr_v.borders.colors, [text; 4]);
        assert_eq!(rtl_v.borders.colors, [text; 4]);

        // Deferred `borderColor: color-mix(currentColor, ...)` followed by
        // `borderStartColor: currentColor` or `borderLeftColor: currentColor`
        // must not wipe out `current_colors` during `apply_current_color` replay.
        let mut s = Style::default();
        s.set(
            "borderColor",
            Str("color-mix(in srgb, currentColor, #ffffff)"),
        )
        .unwrap();
        s.set("borderStartColor", Str("currentColor")).unwrap();
        s.apply_current_color(text);
        let (_, ltr_v, _) = resolve(&s, false);
        let (_, rtl_v, _) = resolve(&s, true);
        assert_eq!(ltr_v.borders.colors[3], text);
        assert_ne!(ltr_v.borders.colors[1], text);
        assert_eq!(rtl_v.borders.colors[1], text);
        assert_ne!(rtl_v.borders.colors[3], text);

        let mut s = Style::default();
        s.set(
            "borderColor",
            Str("color-mix(in srgb, currentColor, #ffffff)"),
        )
        .unwrap();
        s.set("borderLeftColor", Str("currentColor")).unwrap();
        s.apply_current_color(text);
        let (_, ltr_v, _) = resolve(&s, false);
        assert_eq!(ltr_v.borders.colors[3], text);
        assert_ne!(ltr_v.borders.colors[1], text);

        // Top-end and bottom-start logical vs physical corner radii + `borderRadius` shorthand.
        let mut s = Style::default();
        s.set("borderRadius", Number(10.0)).unwrap();
        s.set("borderTopEndRadius", Number(7.0)).unwrap();
        s.set("borderTopRightRadius", Number(3.0)).unwrap();
        s.set("borderBottomStartRadius", Number(6.0)).unwrap();
        s.set("borderBottomLeftRadius", Number(2.0)).unwrap();
        let (_, ltr_v, _) = resolve(&s, false);
        let (_, rtl_v, _) = resolve(&s, true);
        assert_eq!(
            ltr_v.radii().to_array(),
            [px(10.0), px(3.0), px(10.0), px(2.0)]
        );
        assert_eq!(
            rtl_v.radii().to_array(),
            [px(7.0), px(3.0), px(6.0), px(2.0)]
        );

        // Within one `StylePatch` object, logical start/end wins over physical
        // left/right and shorthands in any key order (matching Yoga).
        for order in [
            [
                ("padding", Number(4.0)),
                ("paddingLeft", Number(8.0)),
                ("paddingStart", Number(16.0)),
            ],
            [
                ("paddingStart", Number(16.0)),
                ("paddingLeft", Number(8.0)),
                ("padding", Number(4.0)),
            ],
            [
                ("paddingLeft", Number(8.0)),
                ("paddingStart", Number(16.0)),
                ("padding", Number(4.0)),
            ],
        ] {
            let mut patch = StylePatch::default();
            let mut live = Style::default();
            for (k, v) in order {
                patch.set(&mut live, k, v).unwrap();
            }
            let mut replayed = Style::default();
            patch.apply(&mut replayed);
            for st in [&live, &replayed] {
                let (ltr, _, _) = resolve(st, false);
                let (rtl, _, _) = resolve(st, true);
                assert_eq!(
                    (ltr.padding.left, ltr.padding.right),
                    (
                        LengthPercentage::length(16.0),
                        LengthPercentage::length(4.0)
                    )
                );
                assert_eq!(
                    (rtl.padding.left, rtl.padding.right),
                    (
                        LengthPercentage::length(8.0),
                        LengthPercentage::length(16.0)
                    )
                );
            }
        }
    }
}
