use std::{
    ptr::NonNull,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use nsh_core::{FamilyName, ResolvedTextStyle, TextAlign};
use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFIndex, CFMutableAttributedString, CFRange, CFRetained,
    CFString, CFType, CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGColor, CGContext, CGLineCap, CGPath};
use objc2_core_text::{
    CTFont, CTFontSymbolicTraits, CTFrame, CTFramesetter, CTLine, CTRun, kCTFontAttributeName,
    kCTRunDelegateAttributeName,
};

struct CFStringKey(CFRetained<CFString>);
// SAFETY: CFStrings are immutable and thread-safe.
unsafe impl Send for CFStringKey {}
// SAFETY: as above.
unsafe impl Sync for CFStringKey {}

struct SetKey(CFRetained<objc2_core_foundation::CFCharacterSet>);
// SAFETY: immutable CFCharacterSet is thread-safe like CFString.
unsafe impl Send for SetKey {}
// SAFETY: as above.
unsafe impl Sync for SetKey {}

fn hard_break_set() -> &'static CFRetained<objc2_core_foundation::CFCharacterSet> {
    static SET: OnceLock<SetKey> = OnceLock::new();
    let s = SET.get_or_init(|| {
        let chars = CFString::from_static_str("\n\r\u{b}\u{c}\u{85}\u{2028}\u{2029}");
        // SAFETY: static allocator and valid string of the 7 break chars.
        let set = unsafe {
            objc2_core_foundation::CFCharacterSet::with_characters_in_string(None, Some(&chars))
        }
        .expect("mandatory break character set");
        SetKey(set)
    });
    &s.0
}

fn static_key(slot: &'static OnceLock<CFStringKey>, name: &'static str) -> &'static CFString {
    &slot
        .get_or_init(|| CFStringKey(CFString::from_static_str(name)))
        .0
}

/// Attribute marking struck through characters: drawn by the platform in the
/// text's decoration color.
pub fn strikethrough_key() -> &'static CFString {
    static KEY: OnceLock<CFStringKey> = OnceLock::new();
    static_key(&KEY, "NshStrikethroughColor")
}

/// Attribute marking underlined characters whose line CoreText cannot draw
/// (styled, thick or offset).
pub fn underline_key() -> &'static CFString {
    static KEY: OnceLock<CFStringKey> = OnceLock::new();
    static_key(&KEY, "NshUnderlineColor")
}

/// Attribute carrying how drawn decoration lines look: a `CFArray` of
/// [style, thickness (0: the font's), offset (NaN: the font's)].
pub fn decoration_key() -> &'static CFString {
    static KEY: OnceLock<CFStringKey> = OnceLock::new();
    static_key(&KEY, "NshDecorationStyle")
}

/// Attribute marking the characters of a span background (the node that set it,
/// a `CFNumber`).
pub fn background_key() -> &'static CFString {
    static KEY: OnceLock<CFStringKey> = OnceLock::new();
    static_key(&KEY, "NshBackground")
}

/// Attribute marking the ellipsis token of a truncated line (a `CFNumber`):
/// its run claims the characters it cut, which are not on screen to select.
pub fn ellipsis_key() -> &'static CFString {
    static KEY: OnceLock<CFStringKey> = OnceLock::new();
    static_key(&KEY, "NshEllipsis")
}

/// Whether `run` is an inline attachment's placeholder delegate run.
///
/// # Safety
///
/// `run` must be a valid CoreText run belonging to a laid-out line.
pub unsafe fn is_attachment_run(run: &CTRun) -> bool {
    let key: *const CFString = unsafe { kCTRunDelegateAttributeName };
    // SAFETY: caller guarantees `run` is valid; `kCTRunDelegateAttributeName` is
    // an immutable CoreText key.
    unsafe { run.attributes().contains_ptr_key(key.cast()) }
}

/// The angle synthesized italics lean by: CSS's for `oblique` (14°), the
/// slant browsers and Android give italic text in a font without an
/// italic face.
const OBLIQUE_ANGLE: CGFloat = 14.0;

/// `font` leaning by [`OBLIQUE_ANGLE`]: a shear in its matrix, which
/// `CTLineDraw` draws its glyphs with, their advances unchanged
/// (`CTRunDraw` draws in the context's text matrix: set the run's,
/// `CTRunGetTextMatrix`, first).
pub fn oblique(font: &CTFont) -> CFRetained<CTFont> {
    let skew = CGAffineTransform {
        a: 1.0,
        b: 0.0,
        c: OBLIQUE_ANGLE.to_radians().tan(),
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };
    // SAFETY: a valid font; size 0 keeps its size; a live matrix.
    unsafe { font.copy_with_attributes(0.0, &skew, None) }
}

/// Apply the style to a face selected from `family`. System UI faces already
/// have the platform's calibrated weight at the nine standard CSS weights;
/// copying their variation descriptor can lose the UI metrics of CJK fallback
/// fonts. Named faces and intermediate weights still use the exact `wght` axis.
pub fn styled_face(
    font: CFRetained<CTFont>,
    family: FamilyName<'_>,
    style: &ResolvedTextStyle,
    fallback: bool,
) -> CFRetained<CTFont> {
    let mut font = if style.italic {
        // A cascade list ignores a font's shear: keep a fallback without an
        // italic face upright here; slant_fallbacks leans its typeset runs.
        if fallback {
            italic_face(&font).unwrap_or(font)
        } else {
            italic(&font)
        }
    } else {
        font
    };
    // Standard CSS weights on generic families keep the platform UI face; see `docs/dev/pitfalls.md`.
    if matches!(family, FamilyName::Named(_))
        || !matches!(
            style.font_weight,
            100 | 200 | 300 | 400 | 500 | 600 | 700 | 800 | 900
        )
    {
        with_axes(&mut font, &[(*b"wght", f32::from(style.font_weight))]);
    }
    // After the weight: a `wght` among them wins, as in CSS.
    with_axes(&mut font, style.font_variation_settings.axes());
    font
}

/// Set axes of a variable face, each within its range; the others keep their
/// values, and an axis the face lacks is ignored. A static face retains the
/// platform's trait-based matching.
fn with_axes(font: &mut CFRetained<CTFont>, wanted: &[([u8; 4], f32)]) {
    use objc2_core_foundation::CFNumber;
    use objc2_core_text::{
        kCTFontVariationAxisIdentifierKey, kCTFontVariationAxisMaximumValueKey,
        kCTFontVariationAxisMinimumValueKey,
    };
    if wanted.is_empty() {
        return;
    }
    // SAFETY: CoreText returns an array of axis dictionaries with string
    // keys and numeric identifiers and bounds. The descriptor copies change
    // only the specified axes; size and matrix remain those of the font.
    unsafe {
        let Some(axes) = font.variation_axes() else {
            return;
        };
        let axes: &objc2_core_foundation::CFArray<CFDictionary<CFString, CFType>> =
            axes.cast_unchecked();
        let mut descriptor = None;
        for axis in axes.iter() {
            let number = |key: &CFString| axis.get(key)?.downcast::<CFNumber>().ok();
            let Some(id) = number(kCTFontVariationAxisIdentifierKey) else {
                continue;
            };
            let Some(&(_, value)) = wanted
                .iter()
                .find(|(tag, _)| id.as_i32() == Some(i32::from_be_bytes(*tag)))
            else {
                continue;
            };
            let bound = |key| number(key).and_then(|n| n.as_cgfloat());
            let (Some(min), Some(max)) = (
                bound(kCTFontVariationAxisMinimumValueKey),
                bound(kCTFontVariationAxisMaximumValueKey),
            ) else {
                continue;
            };
            let from = descriptor.take().unwrap_or_else(|| font.font_descriptor());
            descriptor = Some(from.copy_with_variation(&id, CGFloat::from(value).clamp(min, max)));
        }
        if let Some(descriptor) = descriptor {
            *font = font.copy_with_attributes(0.0, std::ptr::null(), Some(&descriptor));
        }
    }
}

/// The italic face of `font`'s family, if it has one.
pub fn italic_face(font: &CTFont) -> Option<CFRetained<CTFont>> {
    let italic = CTFontSymbolicTraits::TraitItalic;
    // SAFETY: a valid font; size 0 and a null matrix keep its own.
    unsafe { font.copy_with_symbolic_traits(0.0, std::ptr::null(), italic, italic) }
}

/// The font of italic text in `font`: its italic face, or `font` leaning
/// ([`oblique`]) where its family has none (CJK fonts, a family shipped
/// without italics), as CSS synthesizes one (`font-synthesis: style`).
pub fn italic(font: &CTFont) -> CFRetained<CTFont> {
    italic_face(font).unwrap_or_else(|| oblique(font))
}

/// Whether text in `font` comes out slanted: an italic face, or a shear in
/// its matrix.
fn slanted(font: &CTFont) -> bool {
    // SAFETY: a valid font.
    unsafe {
        font.symbolic_traits()
            .contains(CTFontSymbolicTraits::TraitItalic)
            || font.matrix().c != 0.0
    }
}

/// Whether `font` has a glyph for every character of `range` in `text`
/// (CoreText maps line breaks and tabs in every font).
fn covers(font: &CTFont, text: &CFString, range: CFRange) -> bool {
    let len = match usize::try_from(range.length) {
        Ok(len) if len > 0 => len,
        _ => return true,
    };
    let mut chars = vec![0_u16; len];
    let mut glyphs = vec![0_u16; len];
    // SAFETY: `range` lies within the string; both buffers hold its length.
    unsafe {
        text.characters(range, chars.as_mut_ptr());
        font.glyphs_for_characters(
            NonNull::from(&mut chars[..]).cast(),
            NonNull::from(&mut glyphs[..]).cast(),
            range.length,
        )
    }
}

/// Slants the characters of `range` in `string` that CoreText takes from
/// another font than `font`, the range's italic font ([`italic`]), where
/// that font has no italic face: CJK text in the system font's italic,
/// whose fallback fonts are upright, and a family list's fallbacks without
/// one, upright in its cascade list (CoreText ignores a matrix there). Each
/// such run gets its font leaning ([`oblique`]). Text `font` has every
/// character of costs one lookup of its glyphs; call it for italic text
/// only.
pub fn slant_fallbacks(string: &CFMutableAttributedString, range: CFRange, font: &CTFont) {
    let attributed: &CFAttributedString = string;
    let Some(text) = attributed.string() else {
        return;
    };
    if covers(font, &text, range) {
        return;
    }
    // The fonts CoreText typesets the range in: its runs' fonts.
    // SAFETY: a valid string and a range within it.
    let Some(part) = (unsafe { CFAttributedString::with_substring(None, Some(attributed), range) })
    else {
        return;
    };
    // SAFETY: a valid attributed string; the line's own run array (of
    // CTRuns) and attribute dictionaries, whose font values are CTFonts;
    // ranges within the string.
    unsafe {
        let line = CTLine::with_attributed_string(&part);
        let runs = line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            let Some(fallback) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
            else {
                continue;
            };
            if slanted(&fallback) {
                continue;
            }
            let at = run.string_range();
            CFMutableAttributedString::set_attribute(
                Some(string),
                CFRange {
                    location: range.location + at.location,
                    length: at.length,
                },
                Some(kCTFontAttributeName),
                Some(oblique(&fallback).as_ref()),
            );
        }
    }
}

/// Returns `(left, width)` relative to the line's origin for glyph `range` in
/// `run` (`range.length == 0` measures the whole run), reusing `positions`.
/// Returns `None` when the run has no glyphs or zero width.
///
/// # Safety
///
/// `run` must be a valid CoreText run and `range` (if non-empty) must lie
/// within `0..run.glyph_count()`.
pub unsafe fn run_visual_span(
    run: &CTRun,
    range: CFRange,
    positions: &mut Vec<CGPoint>,
) -> Option<(CGFloat, CGFloat)> {
    // SAFETY: caller guarantees `run` is valid.
    let count = unsafe { run.glyph_count() };
    let range = if range.length <= 0 {
        CFRange {
            location: 0,
            length: count,
        }
    } else {
        range
    };
    if range.length <= 0 || count <= 0 {
        return None;
    }
    let len = usize::try_from(range.length).ok()?;
    positions.clear();
    positions.resize(len, CGPoint::new(0.0, 0.0));
    let ptr = NonNull::new(positions.as_mut_ptr())?;
    // SAFETY: `positions` has `range.length` elements and `range` lies within `run`.
    unsafe { run.positions(range, ptr) };
    // In right-to-left runs, glyphs appear visually right-to-left while logical
    // indices and string-index offsets sit at the right edge; taking the
    // minimum glyph x gives the visual left edge in both LTR and RTL runs.
    let left = positions
        .iter()
        .map(|p| p.x)
        .fold(CGFloat::INFINITY, CGFloat::min);
    // SAFETY: null out pointers are documented optional by CoreText.
    let width = unsafe {
        run.typographic_bounds(
            range,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (width > 0.0 && left.is_finite()).then_some((left, width))
}

/// How far below the baseline the center of a solid underline of
/// `thickness` goes when no offset is set: where the browser puts it
/// (`nsh_core::TextDecoration::auto_underline`), not the font's own
/// position. Where glyphs cross it, the line breaks ([`ink_gaps`]).
pub fn underline_below(_font: &CTFont, thickness: CGFloat) -> CGFloat {
    let (top, thickness) = nsh_core::TextDecoration::auto_underline(0.0, Some(thickness as f32));
    CGFloat::from(top + thickness / 2.0)
}

/// The thickness of an underline in `font` without one of its own: a
/// sixteenth of the font's size, as the browser draws it
/// (`nsh_core::TextDecoration::auto_underline`).
pub fn underline_thickness(font: &CTFont) -> CGFloat {
    // SAFETY: a metric of a live font.
    let size = unsafe { font.size() } as f32;
    CGFloat::from(nsh_core::TextDecoration::auto_underline(size, None).1)
}

/// An underline of `style` from `x`, `width` long, centered on `y`, as
/// [`stroke_decoration`] draws it, but a solid one (style 0) is left out
/// where `line`'s glyphs cross it ([`ink_gaps`]), the line's origin at
/// `origin` in the same space.
#[allow(clippy::too_many_arguments)]
pub fn stroke_underline(
    cx: &CGContext,
    color: &CGColor,
    style: i32,
    (x, y, width, thickness): (CGFloat, CGFloat, CGFloat, CGFloat),
    whole: (CGFloat, CGFloat),
    line: &CTLine,
    origin: CGPoint,
) {
    if style != 0 {
        stroke_decoration(cx, color, style, x, y, width, thickness, whole);
        return;
    }
    // Glyphs are measured against the unsnapped line: the same band on
    // every line, so each glyph's crossing is measured once.
    let mut gaps = ink_gaps(line, origin.y - y, thickness);
    let (y, thickness) = snap_line(cx, y, thickness);
    let left = (x - origin.x) as f32;
    for (l, r) in nsh_core::SkipInk::pieces(left, left + width as f32, &mut gaps) {
        let l = origin.x + CGFloat::from(l);
        stroke_decoration(
            cx,
            color,
            0,
            l,
            y,
            origin.x + CGFloat::from(r) - l,
            thickness,
            whole,
        );
    }
}

/// The center and thickness of a horizontal line centered on `y` and
/// `thickness` thick, its edges moved to whole device pixels of `cx` (at
/// least one pixel thick), as browsers and AppKit snap underlines: a
/// 1 pt line at 2x covers two whole rows instead of greying three.
fn snap_line(cx: &CGContext, y: CGFloat, thickness: CGFloat) -> (CGFloat, CGFloat) {
    let c = Some(cx);
    let rect = CGRect::new(
        CGPoint::new(0.0, y - thickness / 2.0),
        CGSize::new(1.0, thickness),
    );
    let device = CGContext::convert_rect_to_device_space(c, rect);
    let (top, bottom) = (device.origin.y, device.origin.y + device.size.height);
    if !(top.is_finite() && bottom.is_finite()) || device.size.width <= 0.0 {
        return (y, thickness);
    }
    // The thickness first, so every line of a paragraph gets the same
    // whole number of pixels wherever its baseline falls.
    let height = (bottom - top).round().max(1.0);
    let top = top.round();
    let bottom = top + height;
    let snapped = CGContext::convert_rect_to_user_space(
        c,
        CGRect::new(
            CGPoint::new(device.origin.x, top),
            CGSize::new(device.size.width, bottom - top),
        ),
    );
    (
        snapped.origin.y + snapped.size.height / 2.0,
        snapped.size.height.abs(),
    )
}

/// How far the bottom of an underline drawn by the backends (y-up text
/// space, `stroke_decoration`) reaches below the baseline in `font`:
/// `style`, `thickness` (0: the font's) and `offset` (NaN: none) as
/// encoded by the text engine (`decoration_key`), a pixel more for
/// antialiasing. A text view lets its content draw this far under its
/// frame, whose bottom is no higher than the last baseline.
pub fn underline_reach(font: &CTFont, style: i32, thickness: CGFloat, offset: CGFloat) -> CGFloat {
    run_underline(font, style, thickness, offset).reach()
}

/// The underline of a run in `font` before it joins its neighbors'
/// ([`line_underlines`]): `style`, `thickness` (0: the font's) and
/// `offset` (NaN: none) as the text engine encodes them.
pub fn run_underline(
    font: &CTFont,
    style: i32,
    thickness: CGFloat,
    offset: CGFloat,
) -> RunUnderline {
    let thickness = if thickness > 0.0 {
        thickness
    } else {
        underline_thickness(font)
    };
    let center = if offset.is_nan() {
        underline_below(font, thickness)
    } else {
        offset + thickness / 2.0
    };
    RunUnderline {
        below: center,
        thickness,
        style,
        shift: 0.0,
        extend: 0.0,
    }
}

/// A run's underline as the backends draw it (y-up text space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunUnderline {
    /// How far below the baseline its center goes.
    pub below: CGFloat,
    pub thickness: CGFloat,
    /// The decoration style, as `decoration_key` encodes it.
    pub style: i32,
    /// The run's baseline shift (up), which its line goes with.
    pub shift: CGFloat,
    /// How much longer the line of the stretch that ends the run on the
    /// right is drawn: to the left edge of the next run sharing its line,
    /// across the room CoreText leaves between a CJK and a Latin run
    /// (`中文 gypsy` in an English locale), which no run's bounds hold.
    pub extend: CGFloat,
}

impl RunUnderline {
    /// How far its bottom reaches below the baseline, a pixel more for
    /// antialiasing: double lines go a thickness lower, a wave 1.5
    /// (`stroke_decoration`).
    pub fn reach(&self) -> CGFloat {
        let spread = match self.style {
            1 => self.thickness,
            4 => self.thickness * 1.5,
            _ => 0.0,
        };
        (self.below + spread + self.thickness / 2.0 + 1.0 - self.shift.min(0.0)).max(0.0)
    }
}

/// The underlines of the runs of `line`, by run (`None`: not underlined).
///
/// Neighboring runs underlined at the default position and thickness (no
/// `underlineOffset` or `textDecorationThickness`) and in one style share
/// one line, at the lowest of
/// their positions (`underline_below`) and in the thickest of their
/// thicknesses: a run in a fallback font (`中文` in a Latin span, or the
/// other way around) puts its own lower or thinner, and the line would
/// step where the font changes.
pub fn line_underlines(line: &CTLine) -> Vec<Option<RunUnderline>> {
    // Each run's own, whether it takes the default position, and its left
    // and right edges.
    type Own = Option<(RunUnderline, bool, (CGFloat, CGFloat))>;
    let mut own: Vec<Own> = Vec::new();
    let mut positions = Vec::new();
    // SAFETY: the line's own run array (of CTRuns) and their attribute
    // dictionaries, whose values have the types the text engines set.
    unsafe {
        let runs = line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            if attributes.get(underline_key()).is_none() || is_attachment_run(run) {
                own.push(None);
                continue;
            }
            let Some(font) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
            else {
                own.push(None);
                continue;
            };
            let (mut style, mut thickness, mut offset) = (0, 0.0, CGFloat::NAN);
            if let Some(d) = attributes
                .get(decoration_key())
                .and_then(|d| d.downcast::<objc2_core_foundation::CFArray>().ok())
            {
                let n = |i: CFIndex| {
                    (*d.value_at_index(i)
                        .cast::<objc2_core_foundation::CFNumber>())
                    .as_cgfloat()
                    .unwrap_or(0.0)
                };
                style = n(0) as i32;
                thickness = n(1);
                offset = n(2);
            }
            let default = offset.is_nan() && thickness <= 0.0;
            if thickness <= 0.0 {
                thickness = underline_thickness(&font);
            }
            let shift = attributes
                .get(objc2_core_text::kCTBaselineOffsetAttributeName)
                .and_then(|n| n.downcast::<objc2_core_foundation::CFNumber>().ok())
                .and_then(|n| n.as_cgfloat())
                .unwrap_or(0.0);
            let below = if offset.is_nan() {
                underline_below(&font, thickness)
            } else {
                offset + thickness / 2.0
            };
            let whole = CFRange {
                location: 0,
                length: 0,
            };
            let (left, width) = run_visual_span(run, whole, &mut positions).unwrap_or((0.0, 0.0));
            own.push(Some((
                RunUnderline {
                    below,
                    thickness,
                    style,
                    shift,
                    extend: 0.0,
                },
                default,
                (left, left + width),
            )));
        }
    }
    let mut out: Vec<Option<RunUnderline>> = own.iter().map(|u| u.map(|(u, ..)| u)).collect();
    let mut i = 0;
    while i < own.len() {
        let Some((first, true, _)) = own[i] else {
            i += 1;
            continue;
        };
        let mut end = i + 1;
        while matches!(own.get(end), Some(Some((u, true, _))) if u.style == first.style) {
            end += 1;
        }
        if end - i > 1 {
            let group = || own[i..end].iter().flatten();
            let thickness = group().map(|(u, ..)| u.thickness).fold(0.0, CGFloat::max);
            let top = group()
                .map(|(u, ..)| u.below - u.thickness / 2.0)
                .fold(CGFloat::MIN, CGFloat::max);
            // A gap narrower than this between runs is CoreText's spacing,
            // not the text's: about a fifth of an em (a default line is a
            // sixteenth of an em thick).
            let gap = thickness * 16.0 / 5.0;
            for (u, o) in out[i..end].iter_mut().zip(&own[i..end]) {
                let (Some(u), Some((.., (_, right)))) = (u, o) else {
                    continue;
                };
                let right = *right;
                u.below = top + thickness / 2.0;
                u.thickness = thickness;
                if let Some(next) = group()
                    .map(|&(_, _, (left, _))| left)
                    .filter(|&left| left > right - 0.5)
                    .min_by(CGFloat::total_cmp)
                    && next - right <= gap
                {
                    u.extend = (next - right).max(0.0);
                }
            }
        }
        i = end;
    }
    out
}

/// How far the underlines of `line` reach below its baseline
/// ([`RunUnderline::reach`]; 0 when none is underlined).
pub fn line_underline_reach(line: &CTLine) -> CGFloat {
    line_underlines(line)
        .iter()
        .flatten()
        .map(RunUnderline::reach)
        .fold(0.0, CGFloat::max)
}

/// Where the glyphs of `line` cross a solid underline whose center is
/// `below` the baseline and `thickness` thick (y-up text space, x from the
/// line's origin), each widened by the clearance browsers and CoreText
/// leave (`nsh_core::SkipInk`): the line is drawn outside them, so the
/// descenders of `g j p q y` sit over a gap instead of across the line.
/// Attachments and runs whose font has no outlines (color emoji) are
/// skipped.
pub fn ink_gaps(line: &CTLine, below: CGFloat, thickness: CGFloat) -> Vec<(f32, f32)> {
    let mut gaps = Vec::new();
    let mut glyphs: Vec<u16> = Vec::new();
    let mut positions: Vec<CGPoint> = Vec::new();
    let top = (below - thickness / 2.0) as f32;
    // SAFETY: the line's own run array (of CTRuns), their attribute
    // dictionaries, and buffers of each run's glyph count.
    unsafe {
        let runs = line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            if is_attachment_run(run) {
                continue;
            }
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            let Some(font) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
            else {
                continue;
            };
            let n = run.glyph_count();
            if n <= 0 {
                continue;
            }
            glyphs.resize(n as usize, 0);
            positions.resize(n as usize, CGPoint::default());
            let all = CFRange {
                location: 0,
                length: 0,
            };
            run.glyphs(all, NonNull::new_unchecked(glyphs.as_mut_ptr()));
            run.positions(all, NonNull::new_unchecked(positions.as_mut_ptr()));
            let size = font.size() as f32;
            let band = nsh_core::SkipInk::band(top, thickness as f32, size);
            for (&glyph, p) in glyphs.iter().zip(&positions) {
                // CJK glyphs are drawn over (`SkipInk::draws_over`): the
                // font's own advance, not the spacing letter-spacing adds.
                let advance = font.advances_for_glyphs(
                    objc2_core_text::CTFontOrientation::Horizontal,
                    NonNull::from(&glyph),
                    std::ptr::null_mut(),
                    1,
                );
                if nsh_core::SkipInk::draws_over(advance as f32, size) {
                    continue;
                }
                // The band relative to the glyph's own baseline.
                let dy = p.y as f32;
                let at = nsh_core::SkipInk {
                    top: band.top + dy,
                    bottom: band.bottom + dy,
                    pad: band.pad,
                };
                let span = glyph_crossing(&font, glyph, at.top, at.bottom);
                band.push(
                    &mut gaps,
                    span.map(|(l, r)| (p.x as f32 + l, p.x as f32 + r)),
                );
            }
        }
    }
    gaps
}

/// The left and right x (from its origin) of where `glyph`'s outline in
/// `font` crosses the band `top..bottom` below its baseline (y down).
/// Cached per font object, glyph and band on each thread: every
/// underlined line asks on every draw, and CoreText hands runs the same
/// font objects.
fn glyph_crossing(font: &CTFont, glyph: u16, top: f32, bottom: f32) -> Option<(f32, f32)> {
    use std::{cell::RefCell, collections::HashMap};

    use objc2_core_foundation::Type;
    type Key = (usize, u16, u32, u32);
    type Spans = HashMap<Key, Option<(f32, f32)>>;
    type Fonts = HashMap<usize, CFRetained<CTFont>>;
    thread_local! {
        // By font address, the font kept alive with the cache so that the
        // address is not reused while its entries are here.
        static CACHE: RefCell<(Spans, Fonts)> =
            RefCell::new((HashMap::new(), HashMap::new()));
    }
    let key = (
        font as *const CTFont as usize,
        glyph,
        top.to_bits(),
        bottom.to_bits(),
    );
    if let Some(span) = CACHE.with_borrow(|c| c.0.get(&key).copied()) {
        return span;
    }
    let span = measure_glyph_crossing(font, glyph, top, bottom);
    CACHE.with_borrow_mut(|(spans, fonts)| {
        if spans.len() >= 4096 || fonts.len() >= 256 {
            spans.clear();
            fonts.clear();
        }
        fonts.entry(key.0).or_insert_with(|| font.retain());
        spans.insert(key, span);
    });
    span
}

fn measure_glyph_crossing(font: &CTFont, glyph: u16, top: f32, bottom: f32) -> Option<(f32, f32)> {
    use std::ffi::c_void;

    use objc2_core_graphics::{CGPathElement, CGPathElementType};

    struct Walk {
        band: nsh_core::SkipInk,
        start: (f32, f32),
        at: (f32, f32),
        span: Option<(f32, f32)>,
    }
    impl Walk {
        /// To `to` (y down) along a straight segment.
        fn line(&mut self, to: (f32, f32)) {
            if let Some((l, r)) = self.band.segment(self.at.0, self.at.1, to.0, to.1) {
                self.span = Some(self.span.map_or((l, r), |(a, b)| (a.min(l), b.max(r))));
            }
            self.at = to;
        }
    }
    unsafe extern "C-unwind" fn each(info: *mut c_void, element: NonNull<CGPathElement>) {
        // SAFETY: `info` is the `Walk` below; CoreGraphics hands each
        // element with the points its type has.
        let (walk, element) = unsafe { (&mut *info.cast::<Walk>(), element.as_ref()) };
        let point = |i: usize| {
            // SAFETY: as above.
            let p = unsafe { *element.points.as_ptr().add(i) };
            (p.x as f32, -p.y as f32)
        };
        // Curves are walked as 8 straight steps: enough for where a
        // stroke crosses a band a point or two high.
        let curve = |walk: &mut Walk, c: &[(f32, f32)]| {
            let from = walk.at;
            for k in 1..=8 {
                let t = k as f32 / 8.0;
                let u = 1.0 - t;
                let p = match c {
                    [c1, to] => (
                        u * u * from.0 + 2.0 * u * t * c1.0 + t * t * to.0,
                        u * u * from.1 + 2.0 * u * t * c1.1 + t * t * to.1,
                    ),
                    [c1, c2, to] => (
                        u * u * u * from.0
                            + 3.0 * u * u * t * c1.0
                            + 3.0 * u * t * t * c2.0
                            + t * t * t * to.0,
                        u * u * u * from.1
                            + 3.0 * u * u * t * c1.1
                            + 3.0 * u * t * t * c2.1
                            + t * t * t * to.1,
                    ),
                    _ => return,
                };
                walk.line(p);
            }
        };
        match element.r#type {
            CGPathElementType::MoveToPoint => {
                walk.start = point(0);
                walk.at = walk.start;
            }
            CGPathElementType::AddLineToPoint => walk.line(point(0)),
            CGPathElementType::AddQuadCurveToPoint => curve(walk, &[point(0), point(1)]),
            CGPathElementType::AddCurveToPoint => curve(walk, &[point(0), point(1), point(2)]),
            CGPathElementType::CloseSubpath => walk.line(walk.start),
            _ => {}
        }
    }
    // SAFETY: a glyph path of a live font, no matrix.
    let path = unsafe { font.path_for_glyph(glyph, std::ptr::null()) }?;
    let mut walk = Walk {
        band: nsh_core::SkipInk {
            top,
            bottom,
            pad: 0.0,
        },
        start: (0.0, 0.0),
        at: (0.0, 0.0),
        span: None,
    };
    // SAFETY: `walk` outlives the call, which does not keep `info`.
    unsafe { CGPath::apply(Some(&path), (&raw mut walk).cast(), Some(each)) };
    walk.span
}

/// One decoration line centered on `y` (y-up), `style` as encoded by the
/// text engine: solid, double, dotted, dashed, wavy. It is the stretch from
/// `x` of a line `whole` (left edge and width) the dashes are laid out over:
/// the text of one span takes a run per font, and its line is one
/// ([`nsh_core::decoration_strokes`]).
#[allow(clippy::too_many_arguments)]
pub fn stroke_decoration(
    cx: &CGContext,
    color: &CGColor,
    style: i32,
    x: CGFloat,
    y: CGFloat,
    width: CGFloat,
    thickness: CGFloat,
    whole: (CGFloat, CGFloat),
) {
    let c = Some(cx);
    CGContext::save_g_state(c);
    CGContext::set_stroke_color_with_color(c, Some(color));
    CGContext::set_line_width(c, thickness);
    let line = |y: CGFloat| {
        CGContext::move_to_point(c, x, y);
        CGContext::add_line_to_point(c, x + width, y);
    };
    match style {
        1 => {
            // Two lines a thickness apart.
            line(y + thickness);
            line(y - thickness);
        }
        2 => {
            let pattern = [0.0, thickness * 2.0];
            // SAFETY: a two-element pattern.
            unsafe { CGContext::set_line_dash(c, 0.0, pattern.as_ptr(), 2) };
            CGContext::set_line_cap(c, CGLineCap::Round);
            line(y);
        }
        3 => {
            // Whole dashes at both ends of the whole line; this stretch
            // starts `x - left` into it.
            let (left, length) = whole;
            let dashes = nsh_core::DecorationDashes::new(
                nsh_core::Points(length as f32),
                nsh_core::Points(thickness as f32),
            );
            if dashes.count > 1 {
                let pattern = [CGFloat::from(dashes.dash.0), CGFloat::from(dashes.gap.0)];
                // SAFETY: a two-element pattern.
                unsafe { CGContext::set_line_dash(c, x - left, pattern.as_ptr(), 2) };
            }
            line(y);
        }
        4 => {
            // A sine wave, one period per four thicknesses.
            let amplitude = thickness * 1.5;
            let period = (thickness * 4.0).max(4.0);
            let steps = ((width / period) * 8.0).ceil().max(2.0) as usize;
            CGContext::move_to_point(c, x, y);
            for i in 1..=steps {
                let t = width * i as CGFloat / steps as CGFloat;
                let phase = t / period * std::f64::consts::TAU;
                CGContext::add_line_to_point(c, x + t, y + amplitude * phase.sin());
            }
        }
        _ => line(y),
    }
    CGContext::stroke_path(c);
    CGContext::restore_g_state(c);
}

/// Paragraph base direction for the paragraph containing `utf16_offset`, using
/// Unicode UAX #9 rules P2 and P3 (the first strong character outside isolates).
pub fn natural_rtl_at(text: &str, utf16_offset: usize) -> bool {
    use unicode_bidi::{BidiClass, bidi_class};

    let mut paragraph_start = 0;
    let mut utf16 = 0;
    let mut iter = text.char_indices().peekable();
    while let Some((_, ch)) = iter.next() {
        if utf16 >= utf16_offset {
            break;
        }
        utf16 += ch.len_utf16();
        let is_sep = match ch {
            '\r' => {
                if let Some(&(_, '\n')) = iter.peek() {
                    let (_, lf) = iter.next().expect("peeked");
                    utf16 += lf.len_utf16();
                }
                true
            }
            '\n' | '\u{0085}' | '\u{2029}' => true,
            _ => false,
        };
        if is_sep && utf16 <= utf16_offset {
            paragraph_start = iter.peek().map_or(text.len(), |&(next_byte, _)| next_byte);
        }
    }

    let mut isolate_depth = 0usize;
    for ch in text[paragraph_start..].chars() {
        match ch {
            '\n' | '\r' | '\u{0085}' | '\u{2029}' => break,
            // LRI, RLI, FSI open an explicit directional isolate (UAX #9 P2).
            '\u{2066}' | '\u{2067}' | '\u{2068}' => {
                isolate_depth += 1;
                continue;
            }
            // PDI closes the innermost isolate.
            '\u{2069}' => {
                isolate_depth = isolate_depth.saturating_sub(1);
                continue;
            }
            _ => {}
        }
        if isolate_depth > 0 {
            continue;
        }
        match bidi_class(ch) {
            BidiClass::R | BidiClass::AL => return true,
            BidiClass::L => return false,
            _ => {}
        }
    }
    false
}

/// Resolved base writing direction (`true` = RTL) for the paragraph at
/// `utf16_offset`.
pub fn paragraph_is_rtl(writing_direction: Option<bool>, text: &str, utf16_offset: usize) -> bool {
    writing_direction.unwrap_or_else(|| natural_rtl_at(text, utf16_offset))
}

/// Whether a UTF-16 unit ends a paragraph (bidi class B: `\n`, `\r`,
/// U+2029, ...; all in the BMP, so one unit each).
pub fn ends_paragraph(unit: u16) -> bool {
    char::from_u32(unit.into())
        .is_some_and(|c| unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::B)
}

/// Whether the characters `range` of `string` end with a paragraph
/// separator ([`ends_paragraph`]; not U+2028, which breaks a line inside
/// its paragraph).
pub fn line_ends_paragraph(string: &CFAttributedString, range: CFRange) -> bool {
    let end = range.location + range.length;
    end > range.location.max(0)
        && string.string().is_some_and(|chars| {
            // SAFETY: an index within the string.
            end <= chars.length() && ends_paragraph(unsafe { chars.character_at_index(end - 1) })
        })
}

/// UTF-16 end of the mandatory-break segment starting at `start` (the
/// offset of the next mandatory line break at or after `start`, or the
/// string's length): a line's text never reaches past this onto a later one.
/// Found by CoreFoundation in one C call over its cached character set.
pub fn segment_content_end(source: &CFAttributedString, start: CFIndex) -> CFIndex {
    let len = source.length();
    let start = start.clamp(0, len);
    if start >= len {
        return len;
    }
    let Some(chars) = source.string() else {
        return len;
    };
    let mut found = CFRange {
        location: len,
        length: 0,
    };
    // SAFETY: valid string, cached character set and out range.
    let hit = unsafe {
        chars.find_character_from_set(
            Some(hard_break_set()),
            CFRange {
                location: start,
                length: len - start,
            },
            objc2_core_foundation::CFStringCompareFlags::empty(),
            &mut found,
        )
    };
    if hit { found.location } else { len }
}

/// Whether `line` draws an ellipsis token run (marked with [`ellipsis_key`]).
pub fn line_has_ellipsis_token(line: &CTLine) -> bool {
    let token: *const CFString = ellipsis_key();
    // SAFETY: `line` is a valid CoreText line.
    unsafe {
        let runs = line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            if run.attributes().contains_ptr_key(token.cast()) {
                return true;
            }
        }
    }
    false
}

/// The line's typographic width without its trailing whitespace, as drawn.
pub fn trimmed_line_width(line: &CTLine) -> CGFloat {
    // SAFETY: `line` is a live CTLine.
    let w = unsafe {
        line.typographic_bounds(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    w - unsafe { line.trailing_whitespace_width() }
}

/// Whether a last line starting at `start` is cut in `Tail` mode right before
/// another paragraph: the case where `clamped_last_line` draws that paragraph
/// (without trailing whitespace) followed by an ellipsis rather than cutting
/// across text. `measure` uses this to measure that line with its ellipsis.
pub fn cuts_before_paragraph(
    source: &CFAttributedString,
    start: CFIndex,
    ellipsize: nsh_core::EllipsizeMode,
) -> bool {
    if ellipsize != nsh_core::EllipsizeMode::Tail {
        return false;
    }
    let len = source.length();
    let start_c = start.clamp(0, len);
    let seg_end = segment_content_end(source, start_c);
    let chars = source.string();
    // SAFETY: `seg_end` and `seg_end + 1` read only below `len`.
    let unit = |i: CFIndex| chars.as_ref().map(|c| unsafe { c.character_at_index(i) });
    let crlf = seg_end + 1 < len && unit(seg_end) == Some(0x0d) && unit(seg_end + 1) == Some(0x0a);
    seg_end + if crlf { 2 } else { 1 } < len
}

/// The last line of a text cut by `numberOfLines` or the box's height, shared
/// by `truncate` and `truncation_growth` so what is measured is what is drawn.
/// `start` is the cut line's source start.
///
/// - Without another paragraph after the line's own (a break that ends the
///   text starts none), and always for `Head` and `Middle`: the rest of the
///   text, cut by `CTLineCreateTruncatedLine` (`Clip`: not cut).
/// - Before another paragraph, which would continue on the line as its break
///   has no width: the line's own paragraph without its trailing whitespace.
///   `Tail` cuts it to `width`, or puts one `…` after it if it fits, as text
///   is left out either way: an empty line is a bare `…`, as with the
///   browser's `-webkit-line-clamp`. `Clip` leaves it as it is.
pub fn clamped_last_line(
    source: &CFAttributedString,
    typesetter: &objc2_core_text::CTTypesetter,
    start: CFIndex,
    ellipsize: nsh_core::EllipsizeMode,
    attr_index: CFIndex,
    width: CGFloat,
) -> Option<CFRetained<CTLine>> {
    use objc2_core_foundation::CFNumber;
    use objc2_core_text::CTLineTruncationType;

    let len = source.length();
    let start_c = start.clamp(0, len);
    let seg_end = segment_content_end(source, start_c);
    let chars = source.string();
    // SAFETY: only read at `0..len` below.
    let unit = |i: CFIndex| chars.as_ref().map(|c| unsafe { c.character_at_index(i) });
    let crlf = seg_end + 1 < len && unit(seg_end) == Some(0x0d) && unit(seg_end + 1) == Some(0x0a);
    // A break that ends the text hides nothing: the line is cut as without it.
    if seg_end + if crlf { 2 } else { 1 } >= len
        || matches!(
            ellipsize,
            nsh_core::EllipsizeMode::Head | nsh_core::EllipsizeMode::Middle
        )
    {
        // SAFETY: `start..len` lies within `source`.
        let rest = unsafe {
            typesetter.line(CFRange {
                location: start,
                length: len - start,
            })
        };
        let kind = match ellipsize {
            nsh_core::EllipsizeMode::Tail => Some(CTLineTruncationType::End),
            nsh_core::EllipsizeMode::Head => Some(CTLineTruncationType::Start),
            nsh_core::EllipsizeMode::Middle => Some(CTLineTruncationType::Middle),
            nsh_core::EllipsizeMode::Clip => None,
        };
        let Some(kind) = kind else {
            return Some(rest);
        };
        // SAFETY: valid line and token index.
        return unsafe {
            let token = ellipsis_token(source, attr_index);
            rest.truncated_line(width, kind, Some(&token))
        };
    }

    let mut trim_end = seg_end;
    while trim_end > start_c
        && unit(trim_end - 1)
            .and_then(|u| char::from_u32(u32::from(u)))
            .is_some_and(char::is_whitespace)
    {
        trim_end -= 1;
    }
    if ellipsize == nsh_core::EllipsizeMode::Clip {
        // SAFETY: `start_c..trim_end` lies within `source`.
        return Some(unsafe {
            typesetter.line(CFRange {
                location: start_c,
                length: trim_end - start_c,
            })
        });
    }
    // `Tail`: cut `base` (`start_c..trim_end`) to `width` with CoreText first;
    // when `base` is wider than the box it adds the token itself.
    let idx = attr_index.clamp(0, (len - 1).max(0));
    // SAFETY: `start_c..trim_end` lies within `source` and `idx` below `len`.
    let (base, token) = unsafe {
        (
            typesetter.line(CFRange {
                location: start_c,
                length: trim_end - start_c,
            }),
            ellipsis_token(source, idx),
        )
    };
    // SAFETY: valid line and token.
    if let Some(cut) =
        unsafe { base.truncated_line(width, CTLineTruncationType::End, Some(&token)) }
        && line_has_ellipsis_token(&cut)
    {
        return Some(cut);
    }
    // `base` fits `width` on its own: append `…` once at `trim_end`, typeset
    // once; when that overflows `width` cut that single line to `width`.
    // SAFETY: `trim_end <= len` of `source`.
    let prefix = unsafe {
        CFAttributedString::with_substring(
            None,
            Some(source),
            CFRange {
                location: 0,
                length: trim_end,
            },
        )
    }?;
    let string = CFMutableAttributedString::new(None, 0)?;
    // SAFETY: `trim_end` is `string`'s length and `token_range` lies in it.
    unsafe {
        CFMutableAttributedString::replace_attributed_string(
            Some(&string),
            CFRange {
                location: 0,
                length: 0,
            },
            Some(&prefix),
        );
        CFMutableAttributedString::replace_string(
            Some(&string),
            CFRange {
                location: trim_end,
                length: 0,
            },
            Some(&CFString::from_static_str("\u{2026}")),
        );
    }
    let token_range = CFRange {
        location: trim_end,
        length: 1,
    };
    // SAFETY: `idx` lies below `len` of `source` and `token_range` in `string`.
    unsafe {
        if let Some(attributes) = source.attributes(idx, std::ptr::null_mut()) {
            CFMutableAttributedString::set_attributes(
                Some(&string),
                token_range,
                Some(&attributes),
                false,
            );
        }
        CFMutableAttributedString::set_attribute(
            Some(&string),
            token_range,
            Some(ellipsis_key()),
            Some(CFNumber::new_i32(1).as_ref()),
        );
    }
    // SAFETY: `start_c..trim_end + 1` lies within `string`.
    let joined = unsafe {
        CTFramesetter::with_attributed_string(&string)
            .typesetter()
            .line(CFRange {
                location: start_c,
                length: trim_end + 1 - start_c,
            })
    };
    // SAFETY: valid line and out pointers.
    let jw = unsafe {
        joined.typographic_bounds(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if jw <= width {
        return Some(joined);
    }
    // SAFETY: valid line and token.
    unsafe {
        joined
            .truncated_line(width, CTLineTruncationType::End, Some(&token))
            .or(Some(joined))
    }
}

/// A strong right-to-left character (Hebrew, Arabic and the scripts near
/// them), or one in a block that may hold one: a paragraph it starts lays
/// out right to left.
pub fn starts_rtl(c: char) -> bool {
    matches!(c as u32,
        0x0590..=0x08FF | 0x200F | 0x202B | 0x202E | 0x2067 | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF
            | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

/// CoreText flush factor matching `CTParagraphStyle`'s alignment and writing
/// direction for a line (in particular, a truncated last line).
pub fn flush_factor(align: TextAlign, layout_rtl: bool, paragraph_rtl: bool) -> CGFloat {
    match align {
        TextAlign::Left => 0.0,
        TextAlign::Center => 0.5,
        TextAlign::Right => 1.0,
        TextAlign::Auto => {
            if layout_rtl || paragraph_rtl {
                1.0
            } else {
                0.0
            }
        }
        TextAlign::Justify => {
            if paragraph_rtl {
                1.0
            } else {
                0.0
            }
        }
    }
}

/// Pen origin x for a truncated or clipped `line` in a box `width` wide.
///
/// # Safety
///
/// `line` must be a valid CoreText line.
pub unsafe fn truncated_line_x(
    line: &CTLine,
    align: TextAlign,
    layout_rtl: bool,
    paragraph_rtl: bool,
    width: CGFloat,
) -> CGFloat {
    let flush = flush_factor(align, layout_rtl, paragraph_rtl);
    // SAFETY: caller guarantees `line` is valid.
    let (x, right_flush) = unsafe {
        (
            line.pen_offset_for_flush(flush, width),
            line.pen_offset_for_flush(1.0, width),
        )
    };
    if right_flush < 0.0 {
        // A clipped line wider than the box starts at its inline start edge and
        // overflows its inline end edge (the right edge for RTL paragraphs /
        // RTL Auto layouts, `x = 0` for LTR).
        let rtl_start = match align {
            TextAlign::Auto => layout_rtl || paragraph_rtl,
            _ => paragraph_rtl,
        };
        if rtl_start { right_flush } else { 0.0 }
    } else {
        x
    }
}

const MAX_CACHED_RUN_FONTS: usize = 4;

#[derive(Default)]
struct RunFonts {
    fonts: [Option<CFRetained<CTFont>>; MAX_CACHED_RUN_FONTS],
    len: u8,
}

impl RunFonts {
    fn matches(&self, ptrs: &[*const CTFont; MAX_CACHED_RUN_FONTS], len: u8) -> bool {
        if self.len != len {
            return false;
        }
        for i in 0..usize::from(len) {
            let Some(cached) = self.fonts[i].as_deref() else {
                return false;
            };
            if !std::ptr::eq(cached, ptrs[i]) {
                return false;
            }
        }
        true
    }

    /// Collects the deduplicated `CTFont`s of `line`'s runs, returning `None`
    /// when `line` has no runs, a run lacks a font, or more than
    /// [`MAX_CACHED_RUN_FONTS`] distinct fonts appear.
    ///
    /// # Safety
    ///
    /// `line` must be a valid CoreText line.
    unsafe fn from_line(line: &CTLine) -> Option<Self> {
        // SAFETY: valid line; its run array and font attributes.
        unsafe {
            let runs = line.glyph_runs();
            let count = runs.count();
            if count <= 0 {
                return None;
            }
            let mut out = Self::default();
            for i in 0..count {
                let run = &*runs.value_at_index(i).cast::<CTRun>();
                let attributes = run.attributes();
                let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
                let font = attributes
                    .get(kCTFontAttributeName)
                    .and_then(|f| f.downcast::<CTFont>().ok())?;
                let ptr = (&*font) as *const CTFont;
                if out.fonts[..usize::from(out.len)]
                    .iter()
                    .flatten()
                    .any(|existing| std::ptr::eq(&**existing, ptr))
                {
                    continue;
                }
                let slot = usize::from(out.len);
                if slot >= MAX_CACHED_RUN_FONTS {
                    return None;
                }
                out.fonts[slot] = Some(font);
                out.len += 1;
            }
            Some(out)
        }
    }
}

/// One-entry cache of `(up, down)` truncation growth keyed by the
/// deduplicated resolved `CTFont`s of `set` and `shown`, valid for a single
/// uniform-style, attachment-free `Prepared` text when neither line contains
/// a hard break.
pub struct TruncationGrowthCache {
    set: RunFonts,
    shown: RunFonts,
    growth: (CGFloat, CGFloat),
}

// SAFETY: `CTFont` is immutable and thread-safe; the cache is only accessed
// under `Prepared::typesetting`'s lock (macOS) or engine-thread `RefCell` (iOS).
unsafe impl Send for TruncationGrowthCache {}

/// Collects the deduplicated raw `CTFont` pointers of `line`'s runs on the
/// stack without incrementing refcounts for the cache probe.
///
/// # Safety
///
/// `line` must be a valid CoreText line.
unsafe fn collect_run_font_ptrs(
    line: &CTLine,
) -> Option<([*const CTFont; MAX_CACHED_RUN_FONTS], u8)> {
    // SAFETY: valid line; its run array and font attributes.
    unsafe {
        let runs = line.glyph_runs();
        let count = runs.count();
        if count <= 0 {
            return None;
        }
        let mut ptrs = [std::ptr::null::<CTFont>(); MAX_CACHED_RUN_FONTS];
        let mut len = 0u8;
        for i in 0..count {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            let font = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())?;
            let ptr = (&*font) as *const CTFont;
            if ptrs[..usize::from(len)].contains(&ptr) {
                continue;
            }
            let slot = usize::from(len);
            if slot >= MAX_CACHED_RUN_FONTS {
                return None;
            }
            ptrs[slot] = ptr;
            len += 1;
        }
        Some((ptrs, len))
    }
}

/// How much more room the truncated last line `shown` needs above and below
/// its baseline than `set`, the line a frame typeset in its place (`(0, 0)`
/// when it needs none). A head or middle ellipsis keeps the end of the
/// text: a larger font or a taller attachment there is not on `set`.
/// Measuring and laying out a text both ask this, so the box a text
/// measures holds the line it draws.
///
/// Under a fixed `lineHeight` (`MaximumLineHeight`), if either `set` or
/// `shown` has a font ascent exceeding `MaximumLineHeight` (which clamps
/// descent negative in CoreText), `truncated_line_growth` reports `(0.0, 0.0)`
/// symmetrically rather than clamping one side alone (never growing from an
/// oversized font, even at the `+1 pt` boundary where `up == MaximumLineHeight + 1`).
///
/// # Safety
///
/// `framesetter`, `set`, and `shown` must be valid CoreText objects built
/// from `source` (`shown` may hold an ellipsis token marked with
/// [`ellipsis_key`]).
pub unsafe fn truncated_line_growth(
    framesetter: &CTFramesetter,
    source: &CFAttributedString,
    set: &CTLine,
    shown: &CTLine,
    cache: Option<&mut Option<Box<TruncationGrowthCache>>>,
) -> (CGFloat, CGFloat) {
    // Most truncated lines keep only fonts the set line has.
    // SAFETY: valid lines.
    if !unsafe { reaches_past(shown, set) } {
        return (0.0, 0.0);
    }
    // SAFETY: valid lines and source.
    let set_range = unsafe { set.string_range() };
    // SAFETY: valid source and range.
    let set_no_break = set_range.length > 0 && !unsafe { range_has_hard_break(source, set_range) };
    // SAFETY: valid source and lines.
    let cacheable =
        cache.is_some() && set_no_break && !unsafe { line_has_hard_break(source, shown) };
    if cacheable
        && let Some(Some(entry)) = cache.as_deref()
        // SAFETY: valid lines.
        && let (Some((sp, sl)), Some((shp, shl))) =
            unsafe { (collect_run_font_ptrs(set), collect_run_font_ptrs(shown)) }
        && entry.set.matches(&sp, sl)
        && entry.shown.matches(&shp, shl)
    {
        return entry.growth;
    }
    // Compared where a frame places each, under the text's paragraph
    // style: a fixed `lineHeight` keeps a larger font from growing a line
    // (as on any other line), a taller attachment raises that bound. If
    // either side overflows `MaximumLineHeight`, return zero growth rather
    // than clamping one side to `(0, 0)` independently.
    let set_slot = if set_no_break {
        // SAFETY: valid framesetter and single-line range within `source`.
        match unsafe { frame_slot(framesetter, set_range) } {
            // SAFETY: fallback if `set_range` wrapped across lines.
            LineSlot::Wrapped => unsafe { line_slot(source, set) },
            slot => slot,
        }
    } else {
        // SAFETY: the caller's guarantees.
        unsafe { line_slot(source, set) }
    };
    let growth = match set_slot {
        LineSlot::Fit(up, down) => {
            // SAFETY: as above.
            match unsafe { line_slot(source, shown) } {
                LineSlot::Fit(shown_up, shown_down) => {
                    ((shown_up - up).max(0.0), (shown_down - down).max(0.0))
                }
                LineSlot::Overflow | LineSlot::Wrapped => (0.0, 0.0),
            }
        }
        LineSlot::Overflow | LineSlot::Wrapped => (0.0, 0.0),
    };
    if cacheable
        && let Some(slot) = cache
        // SAFETY: valid lines.
        && let (Some(set_fonts), Some(shown_fonts)) =
            unsafe { (RunFonts::from_line(set), RunFonts::from_line(shown)) }
    {
        let entry = TruncationGrowthCache {
            set: set_fonts,
            shown: shown_fonts,
            growth,
        };
        match slot {
            Some(existing) => **existing = entry,
            None => *slot = Some(Box::new(entry)),
        }
    }
    growth
}

/// A marked ellipsis token with the attributes at `index` in `source`.
///
/// # Safety
///
/// `index` must lie within the valid attributed string `source`.
pub unsafe fn ellipsis_token(source: &CFAttributedString, index: CFIndex) -> CFRetained<CTLine> {
    use objc2_core_foundation::CFNumber;
    let string = CFMutableAttributedString::new(None, 0).expect("CFAttributedStringCreateMutable");
    // SAFETY: valid source and index; the token is one UTF-16 unit.
    unsafe {
        CFMutableAttributedString::replace_string(
            Some(&string),
            CFRange {
                location: 0,
                length: 0,
            },
            Some(&CFString::from_static_str("\u{2026}")),
        );
        let range = CFRange {
            location: 0,
            length: 1,
        };
        if let Some(attributes) = source.attributes(index, std::ptr::null_mut()) {
            CFMutableAttributedString::set_attributes(
                Some(&string),
                range,
                Some(&attributes),
                false,
            );
        }
        CFMutableAttributedString::set_attribute(
            Some(&string),
            range,
            Some(ellipsis_key()),
            Some(CFNumber::new_i32(1).as_ref()),
        );
        CTLine::with_attributed_string(&string)
    }
}

/// Make the ellipsis token if it may reach past `than`. A font that has
/// the ellipsis glyph supplies its run's metrics without typesetting a
/// separate line. When the font falls back, or the token inherits a run
/// delegate, only the actual typeset line can answer the question.
///
/// # Safety
///
/// As [`ellipsis_token`]; `than` must be a valid line. `is_attachment`
/// must be true if the token's attributes may contain a run delegate.
pub unsafe fn ellipsis_reaching_past(
    source: &CFAttributedString,
    index: CFIndex,
    is_attachment: bool,
    than: &CTLine,
) -> Option<CFRetained<CTLine>> {
    // SAFETY: valid source, index and line; an immutable CoreText font key.
    unsafe {
        if !is_attachment
            && let Some(font) = source
                .attribute(index, Some(kCTFontAttributeName), std::ptr::null_mut())
                .and_then(|f| f.downcast::<CTFont>().ok())
        {
            let mut character = 0x2026_u16;
            let mut glyph = 0_u16;
            if font.glyphs_for_characters(
                NonNull::from(&mut character),
                NonNull::from(&mut glyph),
                1,
            ) {
                let metrics = (font.ascent(), font.descent(), font.leading());
                return metrics_reach_past(metrics, line_bounds(than))
                    .then(|| ellipsis_token(source, index));
            }
        }
        let token = ellipsis_token(source, index);
        reaches_past(&token, than).then_some(token)
    }
}

/// Whether `line` reaches further above or below its baseline than `than`
/// (its ascent, descent or leading: the largest of its runs').
///
/// # Safety
///
/// Both must be valid lines.
pub unsafe fn reaches_past(line: &CTLine, than: &CTLine) -> bool {
    // SAFETY: valid lines.
    unsafe { metrics_reach_past(line_bounds(line), line_bounds(than)) }
}

/// # Safety
///
/// `line` must be a valid CoreText line.
unsafe fn line_bounds(line: &CTLine) -> (CGFloat, CGFloat, CGFloat) {
    let (mut ascent, mut descent, mut leading) = (0.0, 0.0, 0.0);
    // SAFETY: valid line and out pointers.
    unsafe { line.typographic_bounds(&mut ascent, &mut descent, &mut leading) };
    (ascent, descent, leading)
}

fn metrics_reach_past(
    (a, d, l): (CGFloat, CGFloat, CGFloat),
    (ascent, descent, leading): (CGFloat, CGFloat, CGFloat),
) -> bool {
    const EPSILON: CGFloat = 1e-3;
    a > ascent + EPSILON || d > descent + EPSILON || l > leading + EPSILON
}

const SLOT_WIDTH: CGFloat = 1.0e7;
const SLOT_HEIGHT: CGFloat = 1.0e6;

fn is_hard_break_unit(unit: u16) -> bool {
    matches!(unit, 0x0b | 0x0c | 0x2028)
        || char::from_u32(unit.into())
            .is_some_and(|c| unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::B)
}

/// # Safety
///
/// `source` must be valid and `range` must lie within `source`.
unsafe fn range_has_hard_break(source: &CFAttributedString, range: CFRange) -> bool {
    if range.length <= 0 {
        return true;
    }
    let Some(text) = source.string() else {
        return true;
    };
    let end = range.location + range.length;
    for i in range.location..end {
        // SAFETY: `i` lies within `range`, which lies within `source`.
        if is_hard_break_unit(unsafe { text.character_at_index(i) }) {
            return true;
        }
    }
    false
}

/// # Safety
///
/// `source` and `line` must be valid; non-ellipsis run ranges must lie within `source`.
unsafe fn line_has_hard_break(source: &CFAttributedString, line: &CTLine) -> bool {
    let token: *const CFString = ellipsis_key();
    // SAFETY: valid line and source.
    unsafe {
        let runs = line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            if run.attributes().contains_ptr_key(token.cast()) {
                continue;
            }
            let range = run.string_range();
            if range.length > 0 && range_has_hard_break(source, range) {
                return true;
            }
        }
    }
    false
}

enum LineSlot {
    Fit(CGFloat, CGFloat),
    Overflow,
    Wrapped,
}

/// How far above and below its baseline a single-line frame sets `range` in
/// `framesetter`. Returns `LineSlot::Overflow` when empty or when a fixed
/// `MaximumLineHeight` is exceeded by the line's font ascent (where CoreText
/// clamps descent negative, `down = total - up < 0.0`, so callers treat either
/// side overflowing symmetrically as zero growth instead of depending on a
/// `+1 pt` frame-padding boundary), and `LineSlot::Wrapped` when `range`
/// produced more than one line.
///
/// # Safety
///
/// `framesetter` must be valid and `range` must lie within its string.
unsafe fn frame_slot(framesetter: &CTFramesetter, range: CFRange) -> LineSlot {
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(SLOT_WIDTH, SLOT_HEIGHT));
    // SAFETY: valid framesetter, rect path, and range within the string.
    unsafe {
        let path = CGPath::with_rect(rect, std::ptr::null());
        let frame = framesetter.frame(range, &path, None);
        let lines = frame.lines();
        let count = lines.count();
        if count == 0 {
            return LineSlot::Overflow;
        }
        if count > 1 {
            return LineSlot::Wrapped;
        }
        let mut origin = CGPoint::new(0.0, 0.0);
        frame.line_origins(
            CFRange {
                location: 0,
                length: 1,
            },
            NonNull::from(&mut origin),
        );
        let line = &*lines.value_at_index(0).cast::<CTLine>();
        let mut descent = 0.0;
        line.typographic_bounds(std::ptr::null_mut(), &mut descent, std::ptr::null_mut());
        let up = SLOT_HEIGHT - origin.y;
        let total = (up + descent).ceil();
        let down = total - up;
        if down < 0.0 {
            LineSlot::Overflow
        } else {
            LineSlot::Fit(up, down)
        }
    }
}

/// Whether `line`'s already-resolved run attributes can replace `source`'s
/// attributes in [`line_slot`] without losing source-font ascent elevation.
///
/// # Safety
///
/// `source` and `line` must be valid; non-ellipsis run ranges must lie within `source`.
unsafe fn can_use_resolved_runs(source: &CFAttributedString, line: &CTLine) -> bool {
    const MAX_RUNS: usize = 16;
    let token: *const CFString = ellipsis_key();
    // SAFETY: valid line and source.
    unsafe {
        let runs = line.glyph_runs();
        let count = runs.count();
        if count <= 0 || count as usize > MAX_RUNS {
            return false;
        }
        let mut run_fonts = [std::ptr::null::<CTFont>(); MAX_RUNS];
        let mut n_fonts = 0usize;
        for i in 0..count {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            if let Some(font) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
            {
                run_fonts[n_fonts] = (&*font) as *const CTFont;
                n_fonts += 1;
            }
        }
        let bounds = line_bounds(line);
        for i in 0..count {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            if run.attributes().contains_ptr_key(token.cast()) {
                continue;
            }
            let range = run.string_range();
            if range.length <= 0 {
                continue;
            }
            let Some(src_font) = source
                .attribute(
                    range.location,
                    Some(kCTFontAttributeName),
                    std::ptr::null_mut(),
                )
                .and_then(|f| f.downcast::<CTFont>().ok())
            else {
                return false;
            };
            let ptr = (&*src_font) as *const CTFont;
            if !run_fonts[..n_fonts].contains(&ptr) {
                let src_metrics = (src_font.ascent(), src_font.descent(), src_font.leading());
                if metrics_reach_past(src_metrics, bounds) {
                    return false;
                }
            }
        }
        true
    }
}

/// How far above and below its baseline a frame sets a line holding the
/// characters of `line` (the ellipsis token's included).
///
/// # Safety
///
/// As [`truncated_line_growth`].
unsafe fn line_slot(source: &CFAttributedString, line: &CTLine) -> LineSlot {
    let string = CFMutableAttributedString::new(None, 0).expect("CFAttributedStringCreateMutable");
    let token: *const CFString = ellipsis_key();
    // SAFETY: valid source and line.
    let use_resolved = unsafe { can_use_resolved_runs(source, line) };
    let source_str = source.string();
    // SAFETY: the line's own run array (of CTRuns); run ranges lie within
    // `source` (the caller's guarantee) and appending is at the end.
    unsafe {
        let runs = line.glyph_runs();
        for r in 0..runs.count() {
            let run = &*runs.value_at_index(r).cast::<CTRun>();
            let attributes = run.attributes();
            // A token's run claims the characters it stands for.
            let piece = if attributes.contains_ptr_key(token.cast()) {
                CFAttributedString::new(
                    None,
                    Some(&CFString::from_static_str("\u{2026}")),
                    Some(&attributes),
                )
            } else if use_resolved && let Some(text) = source_str.as_deref() {
                CFString::with_substring(None, Some(text), run.string_range())
                    .and_then(|sub| CFAttributedString::new(None, Some(&sub), Some(&attributes)))
            } else {
                CFAttributedString::with_substring(None, Some(source), run.string_range())
            };
            if let Some(piece) = piece {
                let end = CFAttributedString::length(&string);
                CFMutableAttributedString::replace_attributed_string(
                    Some(&string),
                    CFRange {
                        location: end,
                        length: 0,
                    },
                    Some(&piece),
                );
            }
        }
    }
    // On one line: the hard breaks it holds become spaces, keeping their
    // attributes.
    let length = CFAttributedString::length(&string);
    let units = CFAttributedString::string(&string).map_or_else(Vec::new, |s| {
        // SAFETY: indices below the string's length.
        (0..length)
            .map(|i| unsafe { s.character_at_index(i) })
            .collect()
    });
    for (i, unit) in units.into_iter().enumerate() {
        if is_hard_break_unit(unit) {
            // SAFETY: a one-unit range within the string.
            unsafe {
                CFMutableAttributedString::replace_string(
                    Some(&string),
                    CFRange {
                        location: i as CFIndex,
                        length: 1,
                    },
                    Some(&CFString::from_static_str(" ")),
                );
            }
        }
    }
    let whole = CFRange {
        location: 0,
        length: 0,
    };
    let attributed: &CFAttributedString = &string;
    // SAFETY: a valid attributed string and whole-string range.
    unsafe {
        let framesetter = CTFramesetter::with_attributed_string(attributed);
        frame_slot(&framesetter, whole)
    }
}

/// Whether `line_height` equals `font`'s natural rounded integer height
/// (`round(ascent) + round(descent)`). When `MinimumLineHeight` equals a
/// font's natural rounded line height, CoreText skips expanding `CTLine`
/// typographic bounds to `line_height`, which can leave a fallback-font last
/// line (such as pure CJK falling back from the system UI font to PingFang)
/// 1–2 pt shorter than `line_height`.
pub fn is_near_natural_line_height(font: &CTFont, line_height: CGFloat) -> bool {
    if line_height <= 0.0 || (line_height - line_height.round()).abs() > 1e-4 {
        return false;
    }
    // SAFETY: `font` is a valid CoreText font reference.
    let natural = unsafe { font.ascent().round() + font.descent().round() };
    (line_height - natural).abs() <= 1e-4
}

/// Top edge (in CoreText's y-up frame coordinates) of each line in a frame
/// of height `height` laid out under `MinimumLineHeight = line_height` and
/// `MaximumLineHeight = max_line_height`.
///
/// When `max_line_height <= line_height`, every non-final line steps by exact
/// `line_height`. When `max_line_height > line_height` (a tall inline
/// attachment raised `MaximumLineHeight`), lines taller than `line_height`
/// step by CoreText's quantized metrics rather than raw `ascent + descent +
/// leading`, so each line's top is derived from CoreText's actual
/// `origins_y` and typographic `bounds`.
pub fn fixed_line_tops(
    height: CGFloat,
    line_height: CGFloat,
    max_line_height: CGFloat,
    origins_y: &[CGFloat],
    bounds: &[(CGFloat, CGFloat, CGFloat)],
) -> Vec<CGFloat> {
    let n = origins_y.len().min(bounds.len());
    if n == 0 {
        return Vec::new();
    }
    if max_line_height <= line_height + 1e-4 {
        return (0..n)
            .map(|i| height - i as CGFloat * line_height)
            .collect();
    }
    let mut tops = vec![0.0; n];
    tops[0] = height;
    for i in 1..n {
        let (an, dn, ln) = bounds[i];
        if an + dn + ln >= line_height - 0.01 {
            // Outside the natural-height fast path, CoreText places line `i`'s
            // baseline `round(an)` below its top edge.
            tops[i] = origins_y[i] + an.round();
        } else {
            // Line `i` took the natural-height fast path (integer `line_height`
            // and integer placed ascent), so derive its top from line `i - 1`'s
            // baseline and CoreText's quantized (or clamped) descent.
            let (ap, dp, lp) = bounds[i - 1];
            let prev_top = tops[i - 1];
            if ap + dp + lp < line_height - 0.01 {
                tops[i] = prev_top - line_height;
            } else {
                let up_prev = prev_top - origins_y[i - 1];
                let down_q = (dp.round() + lp.round()).max(line_height - up_prev);
                let down_c = (dp + lp).max(line_height - up_prev);
                let down_prev = if ((ap + dp + lp) - max_line_height).abs() < 1e-2
                    && (ap - up_prev).abs() < 1e-2
                    && (down_c - down_q).abs() > 1e-3
                {
                    // When CoreText clamps line `i - 1` to a fractional
                    // `MaximumLineHeight`, the exact clamped descent leaves
                    // line `i`'s fast-path placed ascent an integer.
                    let delta = origins_y[i - 1] - origins_y[i];
                    let err_q = ((delta - down_q) - (delta - down_q).round()).abs();
                    let err_c = ((delta - down_c) - (delta - down_c).round()).abs();
                    if err_c < err_q { down_c } else { down_q }
                } else {
                    down_q
                };
                tops[i] = origins_y[i - 1] - down_prev;
            }
        }
    }
    tops
}

/// Distance from a line's top to CoreText's placed baseline under a fixed
/// `line_height`. Outside the natural-height fast path, CoreText places the
/// baseline `ascent.round()` below the line's top; when CoreText takes its
/// natural-line-height fast path and leaves raw (or fallback-font) metrics
/// unexpanded, `line_top - origin_y` reflects where CoreText actually placed
/// the baseline so the strut pass does not double-shift the line downward.
pub fn placed_line_ascent(
    ascent: CGFloat,
    descent: CGFloat,
    leading: CGFloat,
    line_top: CGFloat,
    origin_y: CGFloat,
    line_height: CGFloat,
) -> CGFloat {
    if ascent + descent + leading >= line_height - 0.01 {
        ascent.round()
    } else {
        (line_top - origin_y).max(ascent.round())
    }
}

/// Distance from a line's top to the baseline of a font of `ascent` and
/// `descent` under a fixed `line_height`, on a screen of `scale` device
/// pixels per point, as a browser places it: the font's extents rounded to
/// device pixels, and the half of what the line has left above them rounded
/// down to one (CSS's half-leading in Blink; a font's line gap has no part
/// in it).
///
/// CoreText places it a whole number of points down instead
/// ([`placed_line_ascent`]): 13 for the system font at 12/16, where a
/// browser has 12.5 on a 2x screen, so the text sat low in its line.
pub fn strut_baseline(
    ascent: CGFloat,
    descent: CGFloat,
    line_height: CGFloat,
    scale: CGFloat,
) -> CGFloat {
    let (up, down) = ((ascent * scale).round(), (descent * scale).round());
    // A line height an `f32` left a hair under its device pixel is on it.
    let left = line_height * scale - (up + down) + 1e-3;
    (up + (left / 2.0).floor()) / scale
}

/// The device pixels per point a surface's texts are laid out for
/// ([`strut_baseline`]), shared by its text engine: the main thread follows
/// the surface's screen here before it tells the core, which prepares every
/// text again for a new ratio.
#[derive(Clone)]
pub struct DeviceScale(Arc<AtomicU64>);

impl Default for DeviceScale {
    /// One device pixel per point, as the core starts with.
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl DeviceScale {
    pub fn new(scale: CGFloat) -> Self {
        let shared = Self(Arc::default());
        shared.set(scale);
        shared
    }

    pub fn get(&self) -> CGFloat {
        CGFloat::from_bits(self.0.load(Ordering::Relaxed))
    }

    /// Lays texts out for `scale` from now on. One that is not finite and
    /// positive counts as 1.0, as it does in the core.
    pub fn set(&self, scale: CGFloat) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        self.0.store(scale.to_bits(), Ordering::Relaxed);
    }
}

/// A line's ascent, descent and leading (`CTLineGetTypographicBounds`).
pub fn line_metrics(line: &CTLine) -> (CGFloat, CGFloat, CGFloat) {
    // SAFETY: a valid line.
    unsafe { line_bounds(line) }
}

/// Height CoreText omitted from the last line of `frame` (laid out in a
/// box `frame_height` tall, with measured total height `measured_height`)
/// when a fixed `line_height` hit CoreText'''s natural-line-height fast path
/// and the last line fell back to a font with a smaller descent than the base
/// font.
///
/// # Safety
///
/// `frame` must be a live `CTFrame` laid out at `frame_height`.
unsafe fn last_line_height_deficit_in_frame(
    frame: &CTFrame,
    frame_height: CGFloat,
    measured_height: CGFloat,
    line_height: CGFloat,
    max_line_height: CGFloat,
    uniform_step: bool,
) -> CGFloat {
    // SAFETY: caller guarantees `frame` is a live `CTFrame`.
    unsafe {
        let lines = frame.lines();
        let count = lines.count();
        if count == 0 {
            return 0.0;
        }
        let last = &*lines.value_at_index(count - 1).cast::<CTLine>();
        let (mut last_a, mut last_d, mut last_l) = (0.0, 0.0, 0.0);
        last.typographic_bounds(&mut last_a, &mut last_d, &mut last_l);
        if last_a + last_d + last_l >= line_height - 0.01 {
            return 0.0;
        }
        if uniform_step {
            return (count as CGFloat * line_height - measured_height).max(0.0);
        }
        let mut origins = vec![CGPoint::new(0.0, 0.0); count as usize];
        if let Some(ptr) = NonNull::new(origins.as_mut_ptr()) {
            frame.line_origins(
                CFRange {
                    location: 0,
                    length: 0,
                },
                ptr,
            );
        }
        let origins_y: Vec<CGFloat> = origins.iter().map(|p| p.y).collect();
        let mut bounds = Vec::with_capacity(count as usize);
        for i in 0..count - 1 {
            let line = &*lines.value_at_index(i).cast::<CTLine>();
            let (mut a, mut d, mut l) = (0.0, 0.0, 0.0);
            line.typographic_bounds(&mut a, &mut d, &mut l);
            bounds.push((a, d, l));
        }
        bounds.push((last_a, last_d, last_l));
        let tops = fixed_line_tops(
            frame_height,
            line_height,
            max_line_height,
            &origins_y,
            &bounds,
        );
        let last_top = tops.last().copied().unwrap_or(frame_height);
        ((frame_height - last_top) + line_height - measured_height).max(0.0)
    }
}

/// Height CoreText omitted from the last line when a fixed `line_height` hit
/// its natural-line-height fast path and the last line fell back to a font
/// with a smaller descent than the base font.
///
/// When `measured_frame` is `Some((frame, frame_height))`, inspects that
/// already-typeset `CTFrame` directly without building another frame (and in
/// O(1) with no allocations when `max_line_height <= line_height`). Falls
/// back to building a `CTFrame` from `framesetter` only when no measuring
/// frame was built (for example, `numberOfLines`-truncated text).
///
/// # Safety
///
/// `framesetter` must be valid, `range` must lie within its string, and any
/// `measured_frame` must be a live `CTFrame` laid out at `frame_height`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn measure_last_line_deficit(
    framesetter: &CTFramesetter,
    measured_frame: Option<(&CTFrame, CGFloat)>,
    range: CFRange,
    width: CGFloat,
    size: CGSize,
    line_height: CGFloat,
    max_line_height: CGFloat,
) -> CGFloat {
    if line_height <= 0.0 || size.height <= 0.0 {
        return 0.0;
    }
    if size.height < line_height {
        return line_height - size.height;
    }
    let uniform_step = max_line_height <= line_height + 1e-4;
    if uniform_step {
        let nearest = (size.height / line_height).round() * line_height;
        if (size.height - nearest).abs() < 1e-2 {
            return 0.0;
        }
    }
    if let Some((frame, frame_height)) = measured_frame {
        // SAFETY: caller guarantees `frame` is a live `CTFrame` at `frame_height`.
        return unsafe {
            last_line_height_deficit_in_frame(
                frame,
                frame_height,
                size.height,
                line_height,
                max_line_height,
                uniform_step,
            )
        };
    }
    let frame_width = if width.is_finite() && width > 0.0 && width <= 1.0e6 {
        width
    } else {
        size.width.ceil() + 1.0
    };
    if frame_width <= 0.0 {
        return 0.0;
    }
    let rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(frame_width, size.height),
    );
    // SAFETY: caller guarantees `framesetter` and `range` are valid; `rect`
    // has positive finite dimensions.
    unsafe {
        let path = CGPath::with_rect(rect, std::ptr::null());
        let frame = framesetter.frame(range, &path, None);
        last_line_height_deficit_in_frame(
            &frame,
            size.height,
            size.height,
            line_height,
            max_line_height,
            uniform_step,
        )
    }
}

/// Convenience wrapper for callers without a pre-built measuring `CTFrame`.
///
/// # Safety
///
/// `framesetter` must be valid and `range` must lie within its string.
pub unsafe fn last_line_height_deficit(
    framesetter: &CTFramesetter,
    range: CFRange,
    width: CGFloat,
    height: CGFloat,
    line_height: CGFloat,
    max_line_height: CGFloat,
) -> CGFloat {
    if width <= 0.0 {
        return 0.0;
    }
    // SAFETY: caller guarantees `framesetter` and `range` are valid.
    unsafe {
        measure_last_line_deficit(
            framesetter,
            None,
            range,
            width,
            CGSize::new(width, height),
            line_height,
            max_line_height,
        )
    }
}

/// The UTF-16 ranges of `text` to give `kCTLanguageAttributeName` for a
/// text in `language` (a BCP 47 language subtag).
///
/// The attribute picks the Han glyph variants, the CJK punctuation forms
/// and the kana line breaking rules, but it costs: CoreText opens a new ICU
/// line break iterator (`ubrk_open`) for every line it breaks in attributed
/// characters, where unattributed ones share a cached iterator, which made
/// re-wrapping 40 paragraphs 5 times slower. So the characters of the CJK
/// scripts get it, with the punctuation, symbols and spaces next to them.
/// These ranges stop at hard breaks: CoreText can otherwise put several
/// consecutive breaks on one line.
/// Latin and the other scripts are left without it in English, Chinese,
/// Japanese and Korean, whose rules for them are the default ones. Other
/// languages tag the whole text: their Latin, Cyrillic and other letters
/// can change with the language (Turkish `fi`, Serbian `б`, Romanian `ș`,
/// Urdu digits).
pub fn language_ranges(text: &str, language: &str) -> Vec<std::ops::Range<usize>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Class {
        Cjk,
        Other,
        // Punctuation, symbols and spaces: with the CJK text next to them.
        Neutral,
    }
    let len: usize = text.chars().map(char::len_utf16).sum();
    if !matches!(language, "en" | "zh" | "ja" | "ko") {
        return if len == 0 {
            Vec::new()
        } else {
            std::iter::once(0..len).collect()
        };
    }
    // Punctuation CJK fonts draw in their own forms (full-width quotes, the
    // centred ellipsis): tagged throughout a text with CJK in it, so the two
    // quotes of a pair match even around a Latin word.
    let cjk_text = text.chars().any(is_cjk);
    // (start, end, class) runs; marks join the run before them.
    let mut runs: Vec<(usize, usize, Class)> = Vec::new();
    let mut at = 0;
    for c in text.chars() {
        let end = at + c.len_utf16();
        let class = if is_cjk(c) || (cjk_text && is_cjk_form_punctuation(c)) {
            Class::Cjk
        } else if is_mark(c) {
            runs.last().map_or(Class::Neutral, |r| r.2)
        } else if c.is_alphabetic()
            || c.is_ascii_digit()
            || matches!(
                c,
                '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            )
        {
            Class::Other
        } else {
            Class::Neutral
        };
        match runs.last_mut() {
            Some(last) if last.2 == class => last.1 = end,
            _ => runs.push((at, end, class)),
        }
        at = end;
    }
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, &(start, end, class)) in runs.iter().enumerate() {
        let tagged = match class {
            Class::Cjk => true,
            Class::Other => false,
            Class::Neutral => {
                // Runs alternate classes, so a neutral run's neighbours are not neutral.
                (i > 0 && runs[i - 1].2 == Class::Cjk)
                    || runs.get(i + 1).is_some_and(|r| r.2 == Class::Cjk)
            }
        };
        if !tagged {
            continue;
        }
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

/// Characters of the scripts whose glyphs or line breaking follow the
/// language: Han, kana, Hangul and Bopomofo, with the CJK punctuation,
/// fullwidth forms and the ideographic variation selectors.
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF // Hangul Jamo
        | 0x2150..=0x218F // number forms (Ⅳ, ⅓): from the CJK fallback font
        | 0x2460..=0x24FF // enclosed alphanumerics (①)
        | 0x2500..=0x259F // box drawing and blocks
        | 0x2E80..=0x2FDF // CJK radicals, Kangxi radicals
        | 0x2FF0..=0x303F // ideographic description, CJK symbols and punctuation
        | 0x3040..=0x33FF // kana, Bopomofo, Hangul compatibility, Kanbun, strokes, enclosed, compatibility
        | 0x3400..=0x4DBF // Han extension A
        | 0x4E00..=0x9FFF // Han
        | 0xA960..=0xA97F // Hangul Jamo extended A
        | 0xAC00..=0xD7FF // Hangul syllables, Jamo extended B
        | 0xF900..=0xFAFF // Han compatibility
        | 0xFE10..=0xFE1F // vertical forms
        | 0xFE30..=0xFE4F // CJK compatibility forms
        | 0xFF00..=0xFFEF // halfwidth and fullwidth forms
        | 0x1AFF0..=0x1AFFF // kana extended B
        | 0x1B000..=0x1B16F // kana supplement and extended
        | 0x1F200..=0x1F2FF // enclosed ideographic supplement
        | 0x20000..=0x3FFFF // Han supplementary planes
        | 0xE0100..=0xE01EF // ideographic variation selectors
    )
}

/// Punctuation whose glyph a CJK font draws differently from a Latin one:
/// quotes, dashes, the ellipsis and the middle dot.
fn is_cjk_form_punctuation(c: char) -> bool {
    matches!(c as u32,
        0x00B7 | 0x2014..=0x2016 | 0x2018..=0x201F | 0x2025..=0x2027 | 0x2030 | 0x2032..=0x2033 | 0x203B
    )
}

/// Combining marks, variation selectors and joiners: they shape with the
/// character before them, so they share its attribute.
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F
        | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF
        | 0x200C..=0x200D
        | 0x20D0..=0x20FF
        | 0xFE00..=0xFE0F
        | 0xFE20..=0xFE2F
    )
}

#[cfg(test)]
mod tests {
    use std::{ffi::c_void, ptr::NonNull};

    use objc2_core_foundation::{
        CFIndex, CFMutableAttributedString, CFRange, CFRetained, CFString,
    };
    use objc2_core_text::{
        CTFont, CTLine, CTRun, CTRunDelegate, CTRunDelegateCallbacks, kCTFontAttributeName,
        kCTRunDelegateCurrentVersion,
    };

    use super::*;

    /// A default underline sits where the browser puts it (a 1 pt line
    /// whose top is 1 pt below the baseline at 16 pt, whatever the font)
    /// and breaks where the descenders of `g` and `y` cross it, as
    /// CoreText's own and browsers' do; under `x` it runs whole.
    #[test]
    fn an_underline_breaks_around_the_descenders() {
        for family in ["Helvetica", "PingFang SC", "Times New Roman"] {
            let name = CFString::from_str(family);
            // SAFETY: a font by name; no matrix.
            let font = unsafe { CTFont::with_name(&name, 16.0, std::ptr::null()) };
            let thickness = underline_thickness(&font);
            let own = underline_below(&font, thickness);
            assert_eq!((own, thickness), (1.5, 1.0), "{family}");
            let line = |text: &str| {
                let text = CFString::from_str(text);
                let attributes = CFDictionary::<CFString, CFType>::from_slices(
                    // SAFETY: a static CoreText key.
                    &[unsafe { kCTFontAttributeName }],
                    &[font.as_ref()],
                );
                // SAFETY: a fresh string with a font attribute.
                let string = unsafe {
                    CFAttributedString::new(None, Some(&text), Some(attributes.as_opaque()))
                }
                .unwrap();
                // SAFETY: as above.
                unsafe { CTLine::with_attributed_string(&string) }
            };
            let gaps = ink_gaps(&line("xgx"), own, thickness);
            assert_eq!(gaps.len(), 1, "{family}: {gaps:?}");
            let (l, r) = gaps[0];
            assert!(l > 0.0 && r > l, "{family}: {gaps:?}");
            assert!(
                ink_gaps(&line("xxx"), own, thickness).is_empty(),
                "{family}"
            );
            // Measured once, then cached.
            assert_eq!(ink_gaps(&line("xgx"), own, thickness), gaps);
        }
        let name = CFString::from_static_str("Apple Color Emoji");
        // SAFETY: as above.
        let emoji = unsafe { CTFont::with_name(&name, 16.0, std::ptr::null()) };
        assert_eq!(underline_below(&emoji, 1.0), 1.5);
    }

    /// `中文 gypsy` in the system font: CoreText draws `中文` in a fallback font
    /// whose own position (`underlinePosition`) sits elsewhere; the
    /// underlined runs share the browser's one line, which does not depend
    /// on the font.
    #[test]
    fn fallback_runs_share_one_underline() {
        let text = "中文 gypsy";
        let attr = CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
        let s = Some(&*attr);
        let content = CFString::from_str(text);
        let whole = CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: valid mutable attributed string and whole range.
        unsafe { CFMutableAttributedString::replace_string(s, whole, Some(&content)) };
        let range = CFRange {
            location: 0,
            length: text.encode_utf16().count() as CFIndex,
        };
        // The system font, which leaves room in English.
        let name = CFString::from_static_str(".AppleSystemUIFont");
        // SAFETY: a font by name; no matrix.
        let font = unsafe { CTFont::with_name(&name, 20.0, std::ptr::null()) };
        let yes = objc2_core_foundation::CFBoolean::new(true);
        // SAFETY: valid range and attribute values.
        unsafe {
            CFMutableAttributedString::set_attribute(
                s,
                range,
                Some(kCTFontAttributeName),
                Some(font.as_ref()),
            );
            CFMutableAttributedString::set_attribute(
                s,
                range,
                Some(underline_key()),
                Some(yes.as_ref()),
            );
        }
        // SAFETY: `attr` is a valid CFAttributedString.
        let line = unsafe { CTLine::with_attributed_string(&attr) };
        // SAFETY: the line's own runs.
        let fonts: Vec<CFRetained<CTFont>> = unsafe {
            let runs = line.glyph_runs();
            (0..runs.count())
                .map(|i| {
                    let run = &*runs.value_at_index(i).cast::<CTRun>();
                    let attributes = run.attributes();
                    let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
                    attributes
                        .get(kCTFontAttributeName)
                        .and_then(|f| f.downcast::<CTFont>().ok())
                        .expect("a run's font")
                })
                .collect()
        };
        assert!(fonts.len() >= 2, "a fallback run");
        let underlines = line_underlines(&line);
        assert_eq!(underlines.len(), fonts.len());
        let first = underlines[0].expect("underlined");
        for (u, font) in underlines.iter().zip(&fonts) {
            let u = u.expect("underlined");
            assert_eq!((u.below, u.thickness), (first.below, first.thickness));
            let own = underline_thickness(font);
            assert!(u.thickness >= own);
            assert_eq!(u.below, underline_below(font, own));
        }
        assert_eq!(line_underline_reach(&line), first.reach());
    }

    fn test_font() -> CFRetained<CTFont> {
        let name = CFString::from_static_str("Helvetica");
        // SAFETY: valid font name and positive size.
        unsafe { CTFont::with_name(&name, 16.0, std::ptr::null()) }
    }

    fn make_line(text: &str) -> CFRetained<CTLine> {
        let attr = CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
        let whole = CFRange {
            location: 0,
            length: 0,
        };
        let s = Some(&*attr);
        let content = CFString::from_str(text);
        // SAFETY: valid mutable attributed string and whole range.
        unsafe { CFMutableAttributedString::replace_string(s, whole, Some(&content)) };
        let len = text.encode_utf16().count() as CFIndex;
        let range = CFRange {
            location: 0,
            length: len,
        };
        let font = test_font();
        // SAFETY: valid range and CTFont attribute value.
        unsafe {
            CFMutableAttributedString::set_attribute(
                s,
                range,
                Some(kCTFontAttributeName),
                Some(font.as_ref()),
            );
        }
        // SAFETY: `attr` is a valid CFAttributedString.
        unsafe { CTLine::with_attributed_string(&attr) }
    }

    #[test]
    fn natural_rtl_follows_uax9_p2_p3_per_paragraph() {
        assert!(!natural_rtl_at("Hello world", 0));
        assert!(natural_rtl_at("مرحبا بالعالم", 0));
        assert!(natural_rtl_at("שלום", 0));
        assert!(natural_rtl_at("123 ! مرحبا", 0));
        // Isolates are skipped when determining paragraph direction (UAX #9 P2).
        assert!(natural_rtl_at("\u{2067}Hello\u{2069} مرحبا", 0));
        assert!(!natural_rtl_at("\u{2067}مرحبا\u{2069} Hello", 0));
        // Multi-paragraph strings resolve each paragraph independently.
        let two = "Hello\nمرحبا";
        assert!(!natural_rtl_at(two, 0));
        assert!(natural_rtl_at(two, 6));
        let crlf = "Hello\r\nمرحبا";
        assert!(!natural_rtl_at(crlf, 0));
        assert!(natural_rtl_at(crlf, 7));
        // Soft line break (U+2028) stays in the same paragraph; U+2029 starts a new one.
        assert!(!natural_rtl_at("Hello\u{2028}مرحبا", 6));
        assert!(natural_rtl_at("Hello\u{2029}مرحبا", 6));
        // No strong characters defaults to LTR.
        assert!(!natural_rtl_at("12345...", 0));
    }

    #[test]
    fn run_visual_span_uses_leftmost_glyph_for_rtl_runs_and_detects_delegates() {
        let line = make_line("مرحبا بالعالم");
        // SAFETY: valid line and glyph runs array.
        let runs = unsafe { line.glyph_runs() };
        assert!(runs.count() >= 1);
        let mut rtl_runs = 0;
        let mut positions = Vec::new();
        for i in 0..runs.count() {
            // SAFETY: `i` is within bounds.
            let run = unsafe { &*runs.value_at_index(i).cast::<CTRun>() };
            // SAFETY: valid run.
            assert!(!unsafe { is_attachment_run(run) });
            // SAFETY: valid run.
            let (left, width) = unsafe {
                run_visual_span(
                    run,
                    CFRange {
                        location: 0,
                        length: 0,
                    },
                    &mut positions,
                )
            }
            .expect("non-empty run span");
            assert!(width > 0.0, "expected positive width, got {width}");
            // SAFETY: valid run.
            let is_rtl =
                unsafe { run.status() }.contains(objc2_core_text::CTRunStatus::RightToLeft);
            if is_rtl {
                rtl_runs += 1;
                // CoreText places `run.string_range().location` at the *right* edge of an RTL run;
                // `run_visual_span` must return its visual left edge so decorations stay over glyphs.
                // SAFETY: valid run and line.
                let run_start = unsafe { run.string_range().location };
                // SAFETY: valid line and string index.
                let start_x =
                    unsafe { line.offset_for_string_index(run_start, std::ptr::null_mut()) };
                assert!(
                    (start_x - (left + width)).abs() < 1.0,
                    "run_start ({run_start}) sits at the right edge of RTL run {i}: start_x={start_x}, span=({left}, {width})"
                );
            }
        }
        assert!(rtl_runs >= 1, "expected at least one RTL run");

        // Attachment delegate run is recognized by `is_attachment_run`.
        unsafe extern "C-unwind" fn get_zero(_: NonNull<c_void>) -> CGFloat {
            12.0
        }
        static CALLBACKS: CTRunDelegateCallbacks = CTRunDelegateCallbacks {
            version: kCTRunDelegateCurrentVersion as CFIndex,
            dealloc: None,
            getAscent: Some(get_zero),
            getDescent: Some(get_zero),
            getWidth: Some(get_zero),
        };
        // SAFETY: static callbacks, dangling sentinel pointer never dereferenced.
        let delegate =
            unsafe { CTRunDelegate::new(NonNull::from(&CALLBACKS), std::ptr::dangling_mut()) }
                .expect("CTRunDelegate");
        let attr = CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
        let content = CFString::from_static_str("\u{fffc}");
        let s = Some(&*attr);
        // SAFETY: valid attributed string and range.
        unsafe {
            CFMutableAttributedString::replace_string(
                s,
                CFRange {
                    location: 0,
                    length: 0,
                },
                Some(&content),
            );
            CFMutableAttributedString::set_attribute(
                s,
                CFRange {
                    location: 0,
                    length: 1,
                },
                Some(kCTRunDelegateAttributeName),
                Some(delegate.as_ref()),
            );
        }
        // SAFETY: valid attributed string.
        let attach_line = unsafe { CTLine::with_attributed_string(&attr) };
        // SAFETY: valid line.
        let attach_runs = unsafe { attach_line.glyph_runs() };
        assert_eq!(attach_runs.count(), 1);
        // SAFETY: index 0 is within bounds.
        let attach_run = unsafe { &*attach_runs.value_at_index(0).cast::<CTRun>() };
        // SAFETY: valid run.
        assert!(unsafe { is_attachment_run(attach_run) });
        // The delegate's token must use the actual line, not the font metrics.
        let than = make_line("H");
        // SAFETY: valid lines and the attachment is at index zero.
        unsafe {
            let token = ellipsis_token(&attr, 0);
            assert_eq!(
                ellipsis_reaching_past(&attr, 0, true, &than).is_some(),
                reaches_past(&token, &than)
            );
        }
    }

    fn attributed(text: &str) -> CFRetained<CFMutableAttributedString> {
        let attr = CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
        let content = CFString::from_str(text);
        // SAFETY: valid mutable attributed string and whole range.
        unsafe {
            CFMutableAttributedString::replace_string(
                Some(&*attr),
                CFRange {
                    location: 0,
                    length: 0,
                },
                Some(&content),
            );
            CFMutableAttributedString::set_attribute(
                Some(&*attr),
                CFRange {
                    location: 0,
                    length: text.encode_utf16().count() as CFIndex,
                },
                Some(kCTFontAttributeName),
                Some(test_font().as_ref()),
            );
        }
        attr
    }

    /// An end ellipsis follows no whitespace on every backend (#4681).
    /// CoreText is where the other backends' rule comes from: its end
    /// truncation never ends a line after whitespace, so the macOS and iOS
    /// engines, which truncate with it, need no cut of their own. This holds
    /// them to it, at every width.
    #[test]
    fn an_end_truncation_follows_no_whitespace() {
        let source = "Cache layer for the catalogue service and the details of it";
        let units: Vec<u16> = source.encode_utf16().collect();
        let attr = attributed(source);
        let token = attributed("\u{2026}");
        // SAFETY: a valid range and CFNumber value.
        unsafe {
            CFMutableAttributedString::set_attribute(
                Some(&*token),
                CFRange {
                    location: 0,
                    length: 1,
                },
                Some(ellipsis_key()),
                Some(objc2_core_foundation::CFNumber::new_i32(1).as_ref()),
            );
        }
        // SAFETY: valid attributed strings.
        let (rest, token) = unsafe {
            (
                CTLine::with_attributed_string(&attr),
                CTLine::with_attributed_string(&token),
            )
        };
        let key: *const CFString = ellipsis_key();
        let (mut at_word_end, mut inside) = (0, 0);
        for quarter in 80..1200 {
            let width = quarter as f64 / 4.0;
            // SAFETY: valid lines. Too narrow for the token: no line.
            let Some(shown) = (unsafe {
                rest.truncated_line(
                    width,
                    objc2_core_text::CTLineTruncationType::End,
                    Some(&token),
                )
            }) else {
                continue;
            };
            // Where the text shown ends: the token's run is the ellipsis.
            let mut cut = None;
            // SAFETY: the line's own run array (of CTRuns).
            unsafe {
                let runs = shown.glyph_runs();
                for r in 0..runs.count() {
                    let run = &*runs.value_at_index(r).cast::<CTRun>();
                    if !run.attributes().contains_ptr_key(key.cast()) {
                        let range = run.string_range();
                        cut = cut.max(Some(range.location + range.length));
                    }
                }
            }
            let Some(cut) = cut.filter(|&c| (c as usize) < units.len()) else {
                // It fits.
                continue;
            };
            let space = |i: usize| char::from_u32(units[i].into()).is_some_and(char::is_whitespace);
            assert!(
                !space(cut as usize - 1),
                "{width}pt: the ellipsis follows a space, at {cut}"
            );
            if space(cut as usize) {
                at_word_end += 1;
            } else {
                inside += 1;
            }
        }
        assert!(
            at_word_end >= 20 && inside >= 20,
            "{at_word_end} cuts at a word's end, {inside} inside one: the widths prove nothing"
        );
    }

    #[test]
    fn truncated_line_x_aligns_rtl_and_clip_overflow() {
        let short = make_line("مرحبا");
        // SAFETY: valid line.
        let short_w = unsafe {
            short.typographic_bounds(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        let box_w = 240.0;
        // SAFETY: valid line.
        let x_auto = unsafe { truncated_line_x(&short, TextAlign::Auto, false, true, box_w) };
        let x_justify = unsafe { truncated_line_x(&short, TextAlign::Justify, false, true, box_w) };
        assert!((x_auto - (box_w - short_w)).abs() < 0.1, "x_auto={x_auto}");
        assert!(
            (x_justify - (box_w - short_w)).abs() < 0.1,
            "x_justify={x_justify}"
        );
        // `EllipsizeMode::Clip` line wider than the box keeps inline-start at `box_w` for RTL
        // and at `0` for LTR.
        let long_rtl = make_line("مرحبا بالعالم الجميل جدا");
        let long_ltr = make_line("Hello wonderful world of native shell");
        let narrow = 40.0;
        // SAFETY: valid lines.
        let rtl_clip_x =
            unsafe { truncated_line_x(&long_rtl, TextAlign::Auto, false, true, narrow) };
        let rtl_w = unsafe {
            long_rtl.typographic_bounds(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        let ltr_clip_x =
            unsafe { truncated_line_x(&long_ltr, TextAlign::Auto, false, false, narrow) };
        assert!((rtl_clip_x + rtl_w - narrow).abs() < 0.1, "{rtl_clip_x}");
        assert!(ltr_clip_x.abs() < 0.01, "{ltr_clip_x}");
    }

    /// The system font (SF, with an italic face) at 16 pt.
    fn system_font() -> CFRetained<CTFont> {
        // SAFETY: a UI font type and a positive size.
        unsafe {
            CTFont::new_ui_font_for_language(objc2_core_text::CTFontUIFontType::System, 16.0, None)
        }
        .expect("the system font")
    }

    /// PingFang SC, a CJK font without an italic face, at 16 pt.
    fn ping_fang() -> CFRetained<CTFont> {
        let name = CFString::from_static_str("PingFangSC-Regular");
        // SAFETY: valid font name and positive size.
        unsafe { CTFont::with_name(&name, 16.0, std::ptr::null()) }
    }

    fn lean() -> CGFloat {
        OBLIQUE_ANGLE.to_radians().tan()
    }

    /// `text` set in `font` throughout, as an italic span is.
    fn set_in(text: &str, font: &CTFont) -> (CFRetained<CFMutableAttributedString>, CFRange) {
        let attr = CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
        let s = Some(&*attr);
        let range = CFRange {
            location: 0,
            length: text.encode_utf16().count() as CFIndex,
        };
        // SAFETY: a valid mutable attributed string; the range covers it;
        // a CTFont for the font key.
        unsafe {
            CFMutableAttributedString::replace_string(
                s,
                CFRange {
                    location: 0,
                    length: 0,
                },
                Some(&CFString::from_str(text)),
            );
            CFMutableAttributedString::set_attribute(
                s,
                range,
                Some(kCTFontAttributeName),
                Some(font.as_ref()),
            );
        }
        (attr, range)
    }

    /// Adwaita Sans (OFL), subset to H with the wght and opsz axes, as
    /// used by the web backend's variable font registration test.
    fn named_variable_font() -> Option<CFRetained<CTFont>> {
        use objc2_core_foundation::CFData;
        use objc2_core_graphics::{CGDataProvider, CGFont};
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../nsh-platform-web/tests/fonts/AdwaitaSans-Var-Subset.ttf");
        let bytes = std::fs::read(path).ok()?;
        let data = CFData::from_bytes(&bytes);
        let provider = CGDataProvider::with_cf_data(Some(&data)).unwrap();
        let font = CGFont::with_data_provider(&provider).unwrap();
        // SAFETY: a valid font, size and null matrix.
        Some(unsafe { CTFont::with_graphics_font(&font, 16.0, std::ptr::null(), None) })
    }

    fn weight_coordinate(font: &CTFont) -> CGFloat {
        use objc2_core_foundation::CFNumber;
        // SAFETY: a valid variable font; variation dictionaries have
        // numeric axis tags as keys and numeric coordinates as values.
        unsafe {
            let variation = font.variation().expect("variation");
            let coordinates: &CFDictionary<CFNumber, CFNumber> = variation.cast_unchecked();
            coordinates
                .get(&CFNumber::new_i32(i32::from_be_bytes(*b"wght")))
                .and_then(|n| n.as_cgfloat())
                // CoreText omits an axis at its default (400 for both
                // the fixture and system UI face).
                .unwrap_or(400.0)
        }
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn variable_named_and_intermediate_system_weights_keep_their_coordinates() {
        let variable = named_variable_font().expect("OFL variable font fixture");
        let ui = system_font();
        for weight in [100, 400, 450, 500, 550, 900] {
            let style = ResolvedTextStyle {
                font_weight: weight,
                ..Default::default()
            };
            let font = styled_face(
                variable.clone(),
                FamilyName::Named("Adwaita Sans"),
                &style,
                false,
            );
            // SAFETY: the variable face remains the named family.
            assert_eq!(unsafe { font.family_name() }.to_string(), "Adwaita Sans");
            assert_eq!(weight_coordinate(&font), CGFloat::from(weight));
            if matches!(weight, 450 | 550) {
                let font = styled_face(ui.clone(), FamilyName::System, &style, false);
                assert_eq!(weight_coordinate(&font), CGFloat::from(weight));
            }
        }
    }

    /// Only a conservative no-growth result is allowed on the fast path:
    /// compare it with the actual token for fonts that have the ellipsis,
    /// fonts that need to fall back, and language / italic attributes.
    #[test]
    fn ellipsis_precheck_never_skips_a_taller_token() {
        let ui = system_font();
        let variable = named_variable_font();
        if let Some(variable) = &variable {
            // SAFETY: valid font and one-unit input/output buffers.
            unsafe {
                let mut ellipsis = 0x2026_u16;
                let mut glyph = 0_u16;
                assert!(!variable.glyphs_for_characters(
                    NonNull::from(&mut ellipsis),
                    NonNull::from(&mut glyph),
                    1,
                ));
            }
        }
        let ping = ping_fang();
        let style = ResolvedTextStyle {
            font_weight: 450,
            ..Default::default()
        };
        let intermediate = styled_face(ui.clone(), FamilyName::System, &style, false);
        let mut skipped = 0;
        let mut grew = 0;
        let mut fonts = vec![
            ui,
            intermediate,
            italic(&system_font()),
            oblique(&ping),
            ping,
        ];
        if let Some(variable) = variable {
            fonts.push(variable);
        }
        for font in fonts {
            for language in [None, Some("zh-CN"), Some("ja-JP")] {
                let (source, range) = set_in("H中文", &font);
                // SAFETY: valid attributed string, range and immutable keys.
                unsafe {
                    if let Some(language) = language {
                        CFMutableAttributedString::set_attribute(
                            Some(&source),
                            range,
                            Some(objc2_core_text::kCTLanguageAttributeName),
                            Some(CFString::from_str(language).as_ref()),
                        );
                    }
                    let line = CTLine::with_attributed_string(&source);
                    let token = ellipsis_token(&source, range.length - 1);
                    for than in [&*line, &*make_line("H"), &*token] {
                        let check = ellipsis_reaching_past(&source, range.length - 1, false, than);
                        if check.is_none() {
                            skipped += 1;
                            assert!(
                                !reaches_past(&token, than),
                                "font {:?}, language {language:?}",
                                font.family_name()
                            );
                        }
                        if reaches_past(&token, than) {
                            grew += 1;
                            assert!(check.is_some());
                        }
                    }
                }
            }
        }
        assert!(skipped > 0 && grew > 0);

        // Without a font attribute the token's font can only be known
        // by typesetting it.
        // SAFETY: a valid string; no attribute dictionary.
        let source =
            unsafe { CFAttributedString::new(None, Some(&CFString::from_static_str("H")), None) }
                .unwrap();
        let than = make_line("H");
        // SAFETY: valid source and line; index zero lies within the source.
        unsafe {
            let token = ellipsis_token(&source, 0);
            assert_eq!(
                ellipsis_reaching_past(&source, 0, false, &than).is_some(),
                reaches_past(&token, &than)
            );
        }
    }

    /// Naive reference `line_slot` using raw `source` substrings and
    /// `suggest_frame_size_with_constraints` + `frame` (`None` when a fixed
    /// `lineHeight` overflows).
    unsafe fn reference_line_slot(
        source: &CFAttributedString,
        line: &CTLine,
    ) -> Option<(CGFloat, CGFloat)> {
        let string =
            CFMutableAttributedString::new(None, 0).expect("CFAttributedStringCreateMutable");
        let token: *const CFString = ellipsis_key();
        // SAFETY: caller guarantees `source` and `line` are valid.
        unsafe {
            let runs = line.glyph_runs();
            for r in 0..runs.count() {
                let run = &*runs.value_at_index(r).cast::<CTRun>();
                let attributes = run.attributes();
                let piece = if attributes.contains_ptr_key(token.cast()) {
                    CFAttributedString::new(
                        None,
                        Some(&CFString::from_static_str("\u{2026}")),
                        Some(&attributes),
                    )
                } else {
                    CFAttributedString::with_substring(None, Some(source), run.string_range())
                };
                if let Some(piece) = piece {
                    let end = CFAttributedString::length(&string);
                    CFMutableAttributedString::replace_attributed_string(
                        Some(&string),
                        CFRange {
                            location: end,
                            length: 0,
                        },
                        Some(&piece),
                    );
                }
            }
        }
        let length = CFAttributedString::length(&string);
        let units = CFAttributedString::string(&string).map_or_else(Vec::new, |s| {
            // SAFETY: indices below string length.
            (0..length)
                .map(|i| unsafe { s.character_at_index(i) })
                .collect()
        });
        for (i, unit) in units.into_iter().enumerate() {
            if is_hard_break_unit(unit) {
                // SAFETY: one-unit range within `string`.
                unsafe {
                    CFMutableAttributedString::replace_string(
                        Some(&string),
                        CFRange {
                            location: i as CFIndex,
                            length: 1,
                        },
                        Some(&CFString::from_static_str(" ")),
                    );
                }
            }
        }
        let whole = CFRange {
            location: 0,
            length: 0,
        };
        let attributed: &CFAttributedString = &string;
        // SAFETY: valid attributed string and whole-string range.
        unsafe {
            let framesetter = CTFramesetter::with_attributed_string(attributed);
            let size = framesetter.suggest_frame_size_with_constraints(
                whole,
                None,
                CGSize::new(CGFloat::MAX, CGFloat::MAX),
                std::ptr::null_mut(),
            );
            let rect = CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(size.width.ceil() + 1.0, size.height.ceil() + 1.0),
            );
            let path = CGPath::with_rect(rect, std::ptr::null());
            let frame = framesetter.frame(whole, &path, None);
            if frame.lines().count() == 0 {
                return None;
            }
            let mut origin = CGPoint::new(0.0, 0.0);
            frame.line_origins(
                CFRange {
                    location: 0,
                    length: 1,
                },
                NonNull::from(&mut origin),
            );
            let up = rect.size.height - origin.y;
            let down = size.height - up;
            (down >= 0.0).then_some((up, down))
        }
    }

    unsafe fn reference_truncated_line_growth(
        source: &CFAttributedString,
        set: &CTLine,
        shown: &CTLine,
    ) -> (CGFloat, CGFloat) {
        // SAFETY: caller guarantees valid `source`, `set`, and `shown`.
        unsafe {
            if !reaches_past(shown, set) {
                return (0.0, 0.0);
            }
            let (Some((up, down)), Some((shown_up, shown_down))) = (
                reference_line_slot(source, set),
                reference_line_slot(source, shown),
            ) else {
                return (0.0, 0.0);
            };
            ((shown_up - up).max(0.0), (shown_down - down).max(0.0))
        }
    }

    fn system_font_size_weight(size: CGFloat, weight: u16) -> CFRetained<CTFont> {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::{
                NSFont, NSFontWeightBlack, NSFontWeightMedium, NSFontWeightRegular,
            };
            // SAFETY: AppKit font weight constants are immutable statics.
            let ns_weight = unsafe {
                match weight {
                    450..=549 => NSFontWeightMedium,
                    850.. => NSFontWeightBlack,
                    _ => NSFontWeightRegular,
                }
            };
            let font = NSFont::systemFontOfSize_weight(size, ns_weight);
            let ptr = objc2::rc::Retained::into_raw(font).cast::<CTFont>();
            // SAFETY: toll-free bridged `NSFont` -> `CTFont`.
            let ct = unsafe { CFRetained::from_raw(NonNull::new(ptr).expect("non-null font")) };
            styled_face(
                ct,
                FamilyName::System,
                &ResolvedTextStyle {
                    font_size: nsh_core::Points(size as f32),
                    font_weight: weight,
                    ..Default::default()
                },
                false,
            )
        }
        #[cfg(target_os = "ios")]
        {
            use objc2_ui_kit::{
                UIFont, UIFontWeightBlack, UIFontWeightMedium, UIFontWeightRegular,
            };
            // SAFETY: UIKit font weight constants are immutable statics.
            let ui_weight = unsafe {
                match weight {
                    450..=549 => UIFontWeightMedium,
                    850.. => UIFontWeightBlack,
                    _ => UIFontWeightRegular,
                }
            };
            let font = UIFont::systemFontOfSize_weight(size, ui_weight);
            let ptr = objc2::rc::Retained::into_raw(font).cast::<CTFont>();
            // SAFETY: toll-free bridged `UIFont` -> `CTFont`.
            let ct = unsafe { CFRetained::from_raw(NonNull::new(ptr).expect("non-null font")) };
            styled_face(
                ct,
                FamilyName::System,
                &ResolvedTextStyle {
                    font_size: nsh_core::Points(size as f32),
                    font_weight: weight,
                    ..Default::default()
                },
                false,
            )
        }
    }

    fn paragraph_style_with_height(
        min: CGFloat,
        max: CGFloat,
    ) -> CFRetained<objc2_core_text::CTParagraphStyle> {
        use objc2_core_text::{
            CTParagraphStyle, CTParagraphStyleSetting, CTParagraphStyleSpecifier,
        };
        let settings = [
            CTParagraphStyleSetting {
                spec: CTParagraphStyleSpecifier::MinimumLineHeight,
                valueSize: size_of::<CGFloat>(),
                value: NonNull::from(&min).cast(),
            },
            CTParagraphStyleSetting {
                spec: CTParagraphStyleSpecifier::MaximumLineHeight,
                valueSize: size_of::<CGFloat>(),
                value: NonNull::from(&max).cast(),
            },
        ];
        // SAFETY: settings point to live `CGFloat`s of the declared size.
        unsafe { CTParagraphStyle::new(settings.as_ptr(), settings.len()) }
    }

    #[test]
    fn truncated_line_growth_fast_path_matches_reference_slot() {
        use objc2_core_text::{CTLineTruncationType, kCTParagraphStyleAttributeName};

        let font_450 = system_font_size_weight(14.0, 450);
        let font_900 = system_font_size_weight(14.0, 900);
        let font_20 = system_font_size_weight(20.0, 400);
        let font_14 = system_font_size_weight(14.0, 400);
        let font_42 = system_font_size_weight(42.0, 400);
        let font_10 = system_font_size_weight(10.0, 400);
        // SAFETY: valid font name and positive size.
        let tnr_14 = unsafe {
            CTFont::with_name(
                &CFString::from_static_str("TimesNewRomanPSMT"),
                14.0,
                std::ptr::null(),
            )
        };

        let sample = "测试中文截断测量性能测试中文截断测量性能测试中文截断测量性能";

        // 1. Uniform CJK across fonts, line heights, and truncation modes.
        for (name, font) in [
            ("450", &font_450),
            ("900", &font_900),
            ("20pt", &font_20),
            ("14pt", &font_14),
            ("tnr14", &tnr_14),
        ] {
            // CoreText (macOS 27.0) sets the first Chinese text of a process
            // in the 20 point system font 2 points higher than any later
            // one. The reference typesets anew, so the text compared with it
            // must not be the first.
            let (first, whole) = set_in(sample, font);
            // SAFETY: a valid attributed string and its range.
            unsafe { frame_slot(&CTFramesetter::with_attributed_string(&first), whole) };
            for lh in [0.0, 20.0, 24.0] {
                let (attr, range) = set_in(sample, font);
                if lh > 0.0 {
                    let pstyle = paragraph_style_with_height(lh, lh);
                    // SAFETY: valid attributed string, range, and paragraph style.
                    unsafe {
                        CFMutableAttributedString::set_attribute(
                            Some(&attr),
                            range,
                            Some(kCTParagraphStyleAttributeName),
                            Some(pstyle.as_ref()),
                        );
                    }
                }
                let source: &CFAttributedString = &attr;
                // SAFETY: valid attributed string and line ranges.
                unsafe {
                    let framesetter = CTFramesetter::with_attributed_string(source);
                    let typesetter = framesetter.typesetter();
                    let first_len = typesetter.suggest_line_break(0, 140.0);
                    let set = typesetter.line(CFRange {
                        location: 0,
                        length: first_len,
                    });
                    let rest = typesetter.line(CFRange {
                        location: 0,
                        length: range.length,
                    });
                    let token = ellipsis_token(source, range.length - 1);
                    for mode in [
                        CTLineTruncationType::End,
                        CTLineTruncationType::Start,
                        CTLineTruncationType::Middle,
                    ] {
                        let shown = rest.truncated_line(140.0, mode, Some(&token)).unwrap();
                        let expected = reference_truncated_line_growth(source, &set, &shown);
                        let cold_no_cache =
                            truncated_line_growth(&framesetter, source, &set, &shown, None);
                        let mut cache: Option<Box<TruncationGrowthCache>> = None;
                        let cold_cached = truncated_line_growth(
                            &framesetter,
                            source,
                            &set,
                            &shown,
                            Some(&mut cache),
                        );
                        let warm_cached = truncated_line_growth(
                            &framesetter,
                            source,
                            &set,
                            &shown,
                            Some(&mut cache),
                        );
                        assert_eq!(
                            cold_no_cache, expected,
                            "{name} lh={lh} mode={mode:?} cold_no_cache"
                        );
                        assert_eq!(
                            cold_cached, expected,
                            "{name} lh={lh} mode={mode:?} cold_cached"
                        );
                        assert_eq!(
                            warm_cached, expected,
                            "{name} lh={lh} mode={mode:?} warm_cached"
                        );
                    }
                }
            }
        }

        // 2. Mixed sizes: 14pt 450 CJK + 42pt Latin.
        {
            let attr =
                CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
            let s = Some(&*attr);
            let head = "测试中文截断测量性能测试中文";
            let tail = " BIG";
            let head_len = head.encode_utf16().count() as CFIndex;
            let tail_len = tail.encode_utf16().count() as CFIndex;
            // SAFETY: valid mutable attributed string and font attributes.
            unsafe {
                CFMutableAttributedString::replace_string(
                    s,
                    CFRange {
                        location: 0,
                        length: 0,
                    },
                    Some(&CFString::from_str(&format!("{head}{tail}"))),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: 0,
                        length: head_len,
                    },
                    Some(kCTFontAttributeName),
                    Some(font_450.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: head_len,
                        length: tail_len,
                    },
                    Some(kCTFontAttributeName),
                    Some(font_42.as_ref()),
                );
                let source: &CFAttributedString = &attr;
                let framesetter = CTFramesetter::with_attributed_string(source);
                let typesetter = framesetter.typesetter();
                let first_len = typesetter.suggest_line_break(0, 120.0);
                let set = typesetter.line(CFRange {
                    location: 0,
                    length: first_len,
                });
                let rest = typesetter.line(CFRange {
                    location: 0,
                    length: head_len + tail_len,
                });
                let token = ellipsis_token(source, head_len + tail_len - 1);
                for mode in [
                    CTLineTruncationType::End,
                    CTLineTruncationType::Start,
                    CTLineTruncationType::Middle,
                ] {
                    let shown = rest.truncated_line(120.0, mode, Some(&token)).unwrap();
                    let expected = reference_truncated_line_growth(source, &set, &shown);
                    let actual = truncated_line_growth(&framesetter, source, &set, &shown, None);
                    assert_eq!(actual, expected, "mixed 450+42 mode={mode:?}");
                }
            }
        }

        // SAFETY: valid font name and positive size.
        let zapfino_14 = unsafe {
            CTFont::with_name(
                &CFString::from_static_str("Zapfino"),
                14.0,
                std::ptr::null(),
            )
        };
        for (name, primary_font) in [
            ("14pt 450 CJK + 10pt ellipsis Start", &font_450),
            ("14pt Zapfino CJK + 10pt ellipsis Start", &zapfino_14),
        ] {
            let attr =
                CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
            let s = Some(&*attr);
            let body = "测试中文截断测量性能测试中文截断测量性能.";
            let body_len = body.encode_utf16().count() as CFIndex;
            // SAFETY: valid mutable attributed string and font attributes.
            unsafe {
                CFMutableAttributedString::replace_string(
                    s,
                    CFRange {
                        location: 0,
                        length: 0,
                    },
                    Some(&CFString::from_str(body)),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: 0,
                        length: body_len - 1,
                    },
                    Some(kCTFontAttributeName),
                    Some(primary_font.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: body_len - 1,
                        length: 1,
                    },
                    Some(kCTFontAttributeName),
                    Some(font_10.as_ref()),
                );
                let source: &CFAttributedString = &attr;
                let framesetter = CTFramesetter::with_attributed_string(source);
                let typesetter = framesetter.typesetter();
                let first_len = typesetter.suggest_line_break(0, 120.0);
                let set = typesetter.line(CFRange {
                    location: 0,
                    length: first_len,
                });
                let rest = typesetter.line(CFRange {
                    location: 0,
                    length: body_len,
                });
                let token = ellipsis_token(source, body_len - 1);
                let shown = rest
                    .truncated_line(120.0, CTLineTruncationType::Start, Some(&token))
                    .unwrap();
                let expected = reference_truncated_line_growth(source, &set, &shown);
                let actual = truncated_line_growth(&framesetter, source, &set, &shown, None);
                assert_eq!(actual, expected, "{name}");
            }
        }

        // Hard break `\n` inside `set` and `shown`.
        {
            let (attr, range) = set_in("测试中文\n测试中文截断测量性能测试中文", &font_450);
            let source: &CFAttributedString = &attr;
            // SAFETY: valid attributed string and ranges.
            unsafe {
                let framesetter = CTFramesetter::with_attributed_string(source);
                let typesetter = framesetter.typesetter();
                let first_len = typesetter.suggest_line_break(0, 140.0);
                let set = typesetter.line(CFRange {
                    location: 0,
                    length: first_len,
                });
                let rest = typesetter.line(CFRange {
                    location: 0,
                    length: range.length,
                });
                let token = ellipsis_token(source, range.length - 1);
                let shown = rest
                    .truncated_line(140.0, CTLineTruncationType::Middle, Some(&token))
                    .unwrap();
                let expected = reference_truncated_line_growth(source, &set, &shown);
                let mut cache = None;
                let actual =
                    truncated_line_growth(&framesetter, source, &set, &shown, Some(&mut cache));
                assert_eq!(actual, expected, "hard break in set/shown");
                assert!(cache.is_none());
            }
        }

        // Inline attachment (40pt tall) with `lineHeight = 0.0` and `lineHeight = 20.0` (`max = 40.0`).
        {
            unsafe extern "C-unwind" fn get_ascent(_: NonNull<c_void>) -> CGFloat {
                30.0
            }
            unsafe extern "C-unwind" fn get_descent(_: NonNull<c_void>) -> CGFloat {
                10.0
            }
            unsafe extern "C-unwind" fn get_width(_: NonNull<c_void>) -> CGFloat {
                20.0
            }
            static CALLBACKS: CTRunDelegateCallbacks = CTRunDelegateCallbacks {
                version: kCTRunDelegateCurrentVersion as CFIndex,
                dealloc: None,
                getAscent: Some(get_ascent),
                getDescent: Some(get_descent),
                getWidth: Some(get_width),
            };
            // SAFETY: static callbacks, sentinel pointer never dereferenced.
            let delegate =
                unsafe { CTRunDelegate::new(NonNull::from(&CALLBACKS), std::ptr::dangling_mut()) }
                    .expect("CTRunDelegate");

            for (lh, max_lh) in [(0.0, 0.0), (20.0, 40.0)] {
                let attr = CFMutableAttributedString::new(None, 0)
                    .expect("CFMutableAttributedString::new");
                let s = Some(&*attr);
                let text = "测试中文截断测量性能测试中文\u{fffc}";
                let len = text.encode_utf16().count() as CFIndex;
                // SAFETY: valid attributed string and attributes.
                unsafe {
                    CFMutableAttributedString::replace_string(
                        s,
                        CFRange {
                            location: 0,
                            length: 0,
                        },
                        Some(&CFString::from_str(text)),
                    );
                    CFMutableAttributedString::set_attribute(
                        s,
                        CFRange {
                            location: 0,
                            length: len,
                        },
                        Some(kCTFontAttributeName),
                        Some(font_450.as_ref()),
                    );
                    CFMutableAttributedString::set_attribute(
                        s,
                        CFRange {
                            location: len - 1,
                            length: 1,
                        },
                        Some(kCTRunDelegateAttributeName),
                        Some(delegate.as_ref()),
                    );
                    if lh > 0.0 {
                        let pstyle = paragraph_style_with_height(lh, max_lh);
                        CFMutableAttributedString::set_attribute(
                            s,
                            CFRange {
                                location: 0,
                                length: len,
                            },
                            Some(kCTParagraphStyleAttributeName),
                            Some(pstyle.as_ref()),
                        );
                    }
                    let source: &CFAttributedString = &attr;
                    let framesetter = CTFramesetter::with_attributed_string(source);
                    let typesetter = framesetter.typesetter();
                    let first_len = typesetter.suggest_line_break(0, 120.0);
                    let set = typesetter.line(CFRange {
                        location: 0,
                        length: first_len,
                    });
                    let rest = typesetter.line(CFRange {
                        location: 0,
                        length: len,
                    });
                    let token = ellipsis_token(source, len - 2);
                    let shown = rest
                        .truncated_line(120.0, CTLineTruncationType::Start, Some(&token))
                        .unwrap();
                    let expected = reference_truncated_line_growth(source, &set, &shown);
                    let actual = truncated_line_growth(&framesetter, source, &set, &shown, None);
                    assert_eq!(actual, expected, "attachment lh={lh}/{max_lh}");
                }
            }
        }
    }

    #[test]
    fn cached_truncation_growth_matches_cold_layout_across_widths() {
        use objc2_core_text::CTLineTruncationType;

        let font_14 = system_font_size_weight(14.0, 400);
        let font_28 = system_font_size_weight(28.0, 400);
        let body = "alpha beta gamma delta epsilon zeta eta theta iota kappa ";
        let suffix = ".";
        let body_len = body.encode_utf16().count() as CFIndex;
        let suffix_len = suffix.encode_utf16().count() as CFIndex;
        let total_len = body_len + suffix_len;
        let attr = CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
        let s = Some(&*attr);
        // SAFETY: valid mutable attributed string, font attributes, and line ranges.
        unsafe {
            CFMutableAttributedString::replace_string(
                s,
                CFRange {
                    location: 0,
                    length: 0,
                },
                Some(&CFString::from_str(&format!("{body}{suffix}"))),
            );
            CFMutableAttributedString::set_attribute(
                s,
                CFRange {
                    location: 0,
                    length: body_len,
                },
                Some(kCTFontAttributeName),
                Some(font_14.as_ref()),
            );
            CFMutableAttributedString::set_attribute(
                s,
                CFRange {
                    location: body_len,
                    length: suffix_len,
                },
                Some(kCTFontAttributeName),
                Some(font_28.as_ref()),
            );
            let source: &CFAttributedString = &attr;
            let framesetter = CTFramesetter::with_attributed_string(source);
            let typesetter = framesetter.typesetter();
            let token = ellipsis_token(source, total_len - 1);

            let len_110 = typesetter.suggest_line_break(0, 110.0);
            assert!(len_110 < body_len);
            let set_110 = typesetter.line(CFRange {
                location: 0,
                length: len_110,
            });
            let rest = typesetter.line(CFRange {
                location: 0,
                length: total_len,
            });
            let shown_110 = rest
                .truncated_line(110.0, CTLineTruncationType::End, Some(&token))
                .unwrap();

            let len_160 = typesetter.suggest_line_break(0, 160.0);
            assert!(len_160 < body_len);
            assert_ne!(len_110, len_160);
            let set_160 = typesetter.line(CFRange {
                location: 0,
                length: len_160,
            });
            let shown_160 = rest
                .truncated_line(160.0, CTLineTruncationType::End, Some(&token))
                .unwrap();

            let mut cache: Option<Box<TruncationGrowthCache>> = None;
            let first =
                truncated_line_growth(&framesetter, source, &set_110, &shown_110, Some(&mut cache));
            assert_ne!(first, (0.0, 0.0));

            let second =
                truncated_line_growth(&framesetter, source, &set_160, &shown_160, Some(&mut cache));
            let cold = truncated_line_growth(&framesetter, source, &set_160, &shown_160, None);
            assert_eq!(second, cold);
            assert_eq!(second, first);
        }
    }

    #[test]
    fn fixed_line_height_overflow_does_not_grow_at_one_point_boundary() {
        use objc2_core_text::{CTLineTruncationType, kCTParagraphStyleAttributeName};

        let font_14 = system_font_size_weight(14.0, 400);
        let pstyle = paragraph_style_with_height(20.0, 20.0);

        // 30 pt under `lineHeight: 20` yields `up = 21.0`, `total = 20.0`,
        // `down = -1.0` in CoreText; 42 pt yields `up = 26.0`, `down = -6.0`.
        // Neither may grow the fixed `lineHeight`.
        for end_size in [30.0, 42.0] {
            let font_big = system_font_size_weight(end_size, 400);
            let attr =
                CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
            let s = Some(&*attr);
            let head = "alpha beta gamma delta epsilon ";
            let tail = "OMEGA";
            let head_len = head.encode_utf16().count() as CFIndex;
            let tail_len = tail.encode_utf16().count() as CFIndex;
            let total_len = head_len + tail_len;
            // SAFETY: valid mutable attributed string and attributes.
            unsafe {
                CFMutableAttributedString::replace_string(
                    s,
                    CFRange {
                        location: 0,
                        length: 0,
                    },
                    Some(&CFString::from_str(&format!("{head}{tail}"))),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: 0,
                        length: head_len,
                    },
                    Some(kCTFontAttributeName),
                    Some(font_14.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: head_len,
                        length: tail_len,
                    },
                    Some(kCTFontAttributeName),
                    Some(font_big.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: 0,
                        length: total_len,
                    },
                    Some(kCTParagraphStyleAttributeName),
                    Some(pstyle.as_ref()),
                );
                let source: &CFAttributedString = &attr;
                let framesetter = CTFramesetter::with_attributed_string(source);
                let typesetter = framesetter.typesetter();
                let first_len = typesetter.suggest_line_break(0, 140.0);
                let set = typesetter.line(CFRange {
                    location: 0,
                    length: first_len,
                });
                let rest = typesetter.line(CFRange {
                    location: 0,
                    length: total_len,
                });
                let token = ellipsis_token(source, total_len - 1);
                for mode in [
                    CTLineTruncationType::End,
                    CTLineTruncationType::Start,
                    CTLineTruncationType::Middle,
                ] {
                    let shown = rest.truncated_line(140.0, mode, Some(&token)).unwrap();
                    let growth = truncated_line_growth(&framesetter, source, &set, &shown, None);
                    assert_eq!(growth, (0.0, 0.0), "end_size={end_size} mode={mode:?}");
                }
            }
        }
    }

    #[test]
    fn fixed_line_height_head_truncation_with_overflowing_start_does_not_grow() {
        use std::ffi::c_void;

        use objc2_core_text::{
            CTLineTruncationType, CTRunDelegate, CTRunDelegateCallbacks,
            kCTParagraphStyleAttributeName, kCTRunDelegateAttributeName,
            kCTRunDelegateCurrentVersion,
        };

        unsafe extern "C-unwind" fn get_ascent(_: NonNull<c_void>) -> CGFloat {
            8.0
        }
        unsafe extern "C-unwind" fn get_descent(_: NonNull<c_void>) -> CGFloat {
            11.0
        }
        unsafe extern "C-unwind" fn get_width(_: NonNull<c_void>) -> CGFloat {
            10.0
        }
        static CALLBACKS: CTRunDelegateCallbacks = CTRunDelegateCallbacks {
            version: kCTRunDelegateCurrentVersion as CFIndex,
            dealloc: None,
            getAscent: Some(get_ascent),
            getDescent: Some(get_descent),
            getWidth: Some(get_width),
        };

        // SAFETY: static callbacks, sentinel pointer never dereferenced.
        let delegate =
            unsafe { CTRunDelegate::new(NonNull::from(&CALLBACKS), std::ptr::dangling_mut()) }
                .expect("CTRunDelegate");
        let font_14 = system_font_size_weight(14.0, 400);
        let pstyle = paragraph_style_with_height(20.0, 20.0);

        for start_size in [30.0, 42.0] {
            let font_big = system_font_size_weight(start_size, 400);
            let attr =
                CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
            let s = Some(&*attr);
            let big = "BIG ";
            let mid = "alpha beta gamma delta epsilon zeta eta ";
            let attach = "\u{fffc}";
            let tail = " end";
            let big_len = big.encode_utf16().count() as CFIndex;
            let mid_len = mid.encode_utf16().count() as CFIndex;
            let attach_loc = big_len + mid_len;
            let attach_len = attach.encode_utf16().count() as CFIndex;
            let total_len = attach_loc + attach_len + tail.encode_utf16().count() as CFIndex;

            // SAFETY: valid mutable attributed string and CoreText attributes.
            unsafe {
                CFMutableAttributedString::replace_string(
                    s,
                    CFRange {
                        location: 0,
                        length: 0,
                    },
                    Some(&CFString::from_str(&format!("{big}{mid}{attach}{tail}"))),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: 0,
                        length: big_len,
                    },
                    Some(kCTFontAttributeName),
                    Some(font_big.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: big_len,
                        length: total_len - big_len,
                    },
                    Some(kCTFontAttributeName),
                    Some(font_14.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: attach_loc,
                        length: attach_len,
                    },
                    Some(kCTRunDelegateAttributeName),
                    Some(delegate.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    CFRange {
                        location: 0,
                        length: total_len,
                    },
                    Some(kCTParagraphStyleAttributeName),
                    Some(pstyle.as_ref()),
                );

                let source: &CFAttributedString = &attr;
                let framesetter = CTFramesetter::with_attributed_string(source);
                let typesetter = framesetter.typesetter();
                let first_len = typesetter.suggest_line_break(0, 140.0);
                let set = typesetter.line(CFRange {
                    location: 0,
                    length: first_len,
                });
                let rest = typesetter.line(CFRange {
                    location: 0,
                    length: total_len,
                });
                let token = ellipsis_token(source, total_len - 1);
                for mode in [CTLineTruncationType::Start, CTLineTruncationType::Middle] {
                    let shown = rest.truncated_line(140.0, mode, Some(&token)).unwrap();
                    if mode == CTLineTruncationType::Start {
                        assert!(reaches_past(&shown, &set), "start_size={start_size}");
                    }
                    let growth = truncated_line_growth(&framesetter, source, &set, &shown, None);
                    assert_eq!(growth, (0.0, 0.0), "start_size={start_size} mode={mode:?}");
                    assert_eq!(
                        growth,
                        reference_truncated_line_growth(source, &set, &shown),
                        "start_size={start_size} mode={mode:?}"
                    );
                    let mut cache = None;
                    assert_eq!(
                        truncated_line_growth(&framesetter, source, &set, &shown, Some(&mut cache)),
                        (0.0, 0.0),
                        "start_size={start_size} mode={mode:?} cached"
                    );
                }
            }
        }
    }

    /// The typeset runs of `string`: each one's text, its font's shear and
    /// whether that font is an italic face.
    fn typeset(string: &CFMutableAttributedString) -> Vec<(String, CGFloat, bool)> {
        let attributed: &CFAttributedString = string;
        let text = attributed.string().expect("a string").to_string();
        let utf16: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: a valid attributed string; the line's own run array (of
        // CTRuns) and attribute dictionaries, whose font values are CTFonts.
        unsafe {
            let line = CTLine::with_attributed_string(attributed);
            let runs = line.glyph_runs();
            (0..runs.count())
                .map(|i| {
                    let run = &*runs.value_at_index(i).cast::<CTRun>();
                    let attributes = run.attributes();
                    let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
                    let font = attributes
                        .get(kCTFontAttributeName)
                        .and_then(|f| f.downcast::<CTFont>().ok())
                        .expect("a font");
                    let at = run.string_range();
                    let (start, end) = (at.location as usize, (at.location + at.length) as usize);
                    (
                        String::from_utf16_lossy(&utf16[start..end]),
                        font.matrix().c,
                        font.symbolic_traits()
                            .contains(CTFontSymbolicTraits::TraitItalic),
                    )
                })
                .collect()
        }
    }

    #[test]
    fn italic_is_the_italic_face_or_the_font_leaning() {
        let face = italic(&system_font());
        let leaning = italic(&ping_fang());
        // SAFETY: valid fonts.
        unsafe {
            assert!(
                face.symbolic_traits()
                    .contains(CTFontSymbolicTraits::TraitItalic)
            );
            assert_eq!(face.matrix().c, 0.0);
            assert!(italic_face(&ping_fang()).is_none());
            assert!((leaning.matrix().c - lean()).abs() < 1e-9);
            assert_eq!(leaning.size(), 16.0);
            assert_eq!(
                leaning.family_name().to_string(),
                ping_fang().family_name().to_string()
            );
        }
    }

    /// The system font's italic face falls back to upright PingFang for
    /// CJK: those runs lean, the face's own runs keep their shapes.
    #[test]
    fn cjk_in_the_system_italic_leans() {
        let font = italic(&system_font());
        let (string, range) = set_in("Italic 斜体中文 ABC", &font);
        assert!(
            typeset(&string)
                .iter()
                .any(|(text, c, _)| text == "斜体中文" && *c == 0.0),
            "upright before"
        );
        slant_fallbacks(&string, range, &font);
        let runs = typeset(&string);
        for &(ref text, c, face) in &runs {
            if text.contains('斜') {
                assert!(!face && (c - lean()).abs() < 1e-9, "{runs:?}");
            } else {
                assert!(face && c == 0.0, "{runs:?}");
            }
        }
        assert!(runs.iter().any(|(text, ..)| text == "斜体中文"), "{runs:?}");
    }

    /// The fonts CoreText falls back to from a leaning font lean with it
    /// (Hangul from PingFang's lean): their runs are left as set.
    #[test]
    fn fallbacks_of_a_leaning_font_lean_with_it() {
        let font = italic(&ping_fang());
        let (string, range) = set_in("苹方 한글", &font);
        let runs = typeset(&string);
        assert!(
            runs.iter()
                .any(|(text, c, _)| text == "한글" && (c - lean()).abs() < 1e-9),
            "{runs:?}"
        );
        slant_fallbacks(&string, range, &font);
        let mut effective = CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: a valid string, a location within it, a live out range.
        unsafe { string.attribute(0, Some(kCTFontAttributeName), &mut effective) };
        assert_eq!((effective.location, effective.length), (0, range.length));
    }

    /// Text the font has every character of, line breaks included, is
    /// left as it was set: one font throughout.
    #[test]
    fn text_the_italic_face_has_is_left_as_set() {
        let font = italic(&system_font());
        let whole = |s: &str| CFRange {
            location: 0,
            length: s.encode_utf16().count() as CFIndex,
        };
        let latin = "Italic text,\nits second line\r\nand a third";
        assert!(covers(&font, &CFString::from_str(latin), whole(latin)));
        assert!(!covers(
            &font,
            &CFString::from_static_str("Italic 斜体"),
            whole("Italic 斜体")
        ));
        let (string, range) = set_in(latin, &font);
        slant_fallbacks(&string, range, &font);
        let mut effective = CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: a valid string, a location within it, a live out range.
        let set = unsafe { string.attribute(0, Some(kCTFontAttributeName), &mut effective) };
        assert!(set.is_some_and(|f| std::ptr::eq((&*f as *const CFType).cast::<CTFont>(), &*font)));
        assert_eq!((effective.location, effective.length), (0, range.length));
    }

    /// The system font's baselines at 1x, 2x and 3x, as Chromium 159 places
    /// them on macOS, and Arial's, whose line gap a browser leaves out.
    #[test]
    fn a_strut_stands_on_the_browsers_device_pixel() {
        // Ascent and descent per em, then size, line height and the
        // baseline at each scale.
        let system = (0.966_796_875, 0.210_937_5);
        let arial = (0.905_273_437_5, 0.211_914_062_5);
        for ((ascent, descent), size, line_height, browser) in [
            (system, 11.0, 15.0, [12.0, 11.5, 11.0 + 2.0 / 3.0]),
            (system, 12.0, 16.0, [12.0, 12.5, 12.0 + 1.0 / 3.0]),
            (system, 12.0, 17.0, [13.0, 13.0, 13.0]),
            (system, 12.0, 18.0, [13.0, 13.5, 13.0 + 1.0 / 3.0]),
            (system, 13.0, 20.0, [15.0, 15.0, 15.0]),
            (system, 13.0, 21.0, [15.0, 15.5, 15.0 + 1.0 / 3.0]),
            (system, 14.0, 20.0, [15.0, 15.0, 15.0 + 1.0 / 3.0]),
            (system, 16.0, 24.0, [18.0, 18.0, 18.0]),
            (system, 20.0, 28.0, [21.0, 21.5, 21.0 + 1.0 / 3.0]),
            // A line height below the font's own.
            (system, 12.0, 12.0, [10.0, 10.5, 10.0 + 1.0 / 3.0]),
            (arial, 14.0, 20.0, [15.0, 14.5, 14.0 + 2.0 / 3.0]),
        ] {
            for (scale, browser) in [1.0, 2.0, 3.0].into_iter().zip(browser) {
                let placed = strut_baseline(ascent * size, descent * size, line_height, scale);
                assert!(
                    (placed - browser).abs() < 1e-9,
                    "{size}/{line_height} at {scale}x: {placed}, not {browser}"
                );
            }
        }
    }

    #[test]
    fn a_device_scale_is_shared_and_never_nothing() {
        let scale = DeviceScale::default();
        let engine = scale.clone();
        assert_eq!(engine.get(), 1.0);
        scale.set(2.0);
        assert_eq!(engine.get(), 2.0);
        for bad in [0.0, -1.0, CGFloat::NAN, CGFloat::INFINITY] {
            scale.set(bad);
            assert_eq!(engine.get(), 1.0, "{bad}");
        }
    }

    #[test]
    fn placed_line_ascent_distinguishes_expanded_and_natural_fast_path_lines() {
        // Expanded fixed-height line (small 12.6pt span inside 22.75pt line
        // height): CoreText reports quantized ascent 16.0, total 22.75.
        assert_eq!(placed_line_ascent(16.0, 6.75, 0.0, 23.0, 7.0, 22.75), 16.0);
        // Natural-height fast path (pure CJK 13pt / 16pt): CoreText leaves
        // typographic bounds at PingFang's raw 11.18 + 1.82 = 13.0 while
        // placing the baseline 13.0pt below the line top (line_top 15 - oy 2).
        assert_eq!(placed_line_ascent(11.18, 1.82, 0.0, 15.0, 2.0, 16.0), 13.0);
        // Natural-height fast path (22pt / 26pt ASCII: raw 21.27 + 4.64 = 25.91):
        // quantized ascent uses round(21.27) = 21.0, matching line_top - oy.
        assert_eq!(placed_line_ascent(21.27, 4.64, 0.0, 26.0, 5.0, 26.0), 21.0);
        // Unexpanded taller font (e.g. PingFang 13.78 + 4.42 = 18.20 in 18pt,
        // or 30pt span 29.004 + 6.328 in 26pt): CoreText places the baseline
        // round(ascent) below the line top.
        assert_eq!(placed_line_ascent(13.78, 4.42, 0.0, 19.0, 5.0, 18.0), 14.0);
        assert_eq!(
            placed_line_ascent(29.004, 6.328, 0.0, 61.0, 32.0, 26.0),
            29.0
        );
    }

    #[test]
    fn fixed_line_tops_tracks_quantized_steps_without_drift() {
        // Uniform fixed line height: exact multiples of line_height.
        assert_eq!(
            fixed_line_tops(
                63.0,
                16.0,
                16.0,
                &[50.0, 34.0, 18.0, 2.0],
                &[
                    (12.57, 2.74, 0.0),
                    (12.57, 2.74, 0.0),
                    (12.57, 2.74, 0.0),
                    (11.18, 1.82, 0.0),
                ],
            ),
            vec![63.0, 47.0, 31.0, 15.0]
        );
        // 13/16 with 20.5pt attachment (16.4, 4.1) on line 0 and ASCII on line 1:
        // CoreText steps line 0 by 20pt (16 + 4), not 20.5pt -> line 1 top is 16.0.
        assert_eq!(
            fixed_line_tops(
                36.0,
                16.0,
                20.5,
                &[20.0, 3.0],
                &[(16.4, 4.1, 0.0), (12.57, 2.74, 0.0)],
            ),
            vec![36.0, 16.0]
        );
        // 22/26 with 30pt span (29.004, 6.328) on line 0 and pure CJK on line 1:
        // CoreText steps line 0 by 35pt (29 + 6), not 35.33pt -> line 1 top is 25.0.
        assert_eq!(
            fixed_line_tops(
                60.0,
                26.0,
                36.0,
                &[31.0, 4.0],
                &[(29.004, 6.328, 0.0), (18.919, 3.081, 0.0)],
            ),
            vec![60.0, 25.0]
        );
        // Clamped fractional MaximumLineHeight (30.2): line 0's clamped descent 5.2
        // leaves line 1's fast-path ascent an exact integer (21.0).
        let clamped_tops = fixed_line_tops(
            56.0,
            26.0,
            30.2,
            &[31.0, 4.8],
            &[(25.0, 5.2, 0.0), (21.27, 4.64, 0.0)],
        );
        assert!((clamped_tops[1] - 25.8).abs() < 1e-6, "{clamped_tops:?}");
    }

    #[test]
    fn near_natural_line_height_and_last_line_deficit_detect_cjk_shortfall() {
        use objc2_core_foundation::{CFArray, CFDictionary, CFType};
        use objc2_core_text::{
            CTFontDescriptor, CTFontUIFontType, CTParagraphStyle, CTParagraphStyleSetting,
            CTParagraphStyleSpecifier, kCTFontCascadeListAttribute, kCTParagraphStyleAttributeName,
        };

        let sys_font = |size: CGFloat| {
            // SAFETY: valid system UI font request.
            unsafe {
                CTFont::new_ui_font_for_language(CTFontUIFontType::System, size, None)
                    .expect("system UI font")
            }
        };
        let sys13 = sys_font(13.0);
        let sys22 = sys_font(22.0);
        let sys28 = sys_font(28.0);
        let sys30 = sys_font(30.0);

        // Fonts with leading >= 1pt (e.g. Times New Roman 28pt) still take the
        // fast path at round(ascent) + round(descent), excluding leading.
        let times_name = CFString::from_static_str("Times New Roman");
        // SAFETY: valid font name and positive size.
        let times28 = unsafe { CTFont::with_name(&times_name, 28.0, std::ptr::null()) };
        // SAFETY: valid font reference.
        let (ta, td, tl) = unsafe { (times28.ascent(), times28.descent(), times28.leading()) };
        let times_natural = ta.round() + td.round();
        assert!(is_near_natural_line_height(&times28, times_natural));
        assert!(!is_near_natural_line_height(&times28, 0.0));
        assert!(!is_near_natural_line_height(&times28, times_natural - 1.0));
        assert!(!is_near_natural_line_height(&times28, times_natural + 0.5));
        assert!(!is_near_natural_line_height(&times28, times_natural + 1.0));
        if tl >= 1.0 {
            assert!(!is_near_natural_line_height(
                &times28,
                times_natural + tl.floor(),
            ));
        }

        let make_attr = |content: &str, font: &CTFont, min_lh: CGFloat, max_lh: CGFloat| {
            let attr =
                CFMutableAttributedString::new(None, 0).expect("CFMutableAttributedString::new");
            let whole = CFRange {
                location: 0,
                length: 0,
            };
            let s = Some(&*attr);
            let text = CFString::from_str(content);
            // SAFETY: valid mutable attributed string and whole range.
            unsafe { CFMutableAttributedString::replace_string(s, whole, Some(&text)) };
            let range = CFRange {
                location: 0,
                length: content.encode_utf16().count() as CFIndex,
            };
            let mut min_v = min_lh;
            let mut max_v = max_lh;
            let settings = [
                CTParagraphStyleSetting {
                    spec: CTParagraphStyleSpecifier::MinimumLineHeight,
                    valueSize: std::mem::size_of::<CGFloat>(),
                    value: NonNull::from(&mut min_v).cast(),
                },
                CTParagraphStyleSetting {
                    spec: CTParagraphStyleSpecifier::MaximumLineHeight,
                    valueSize: std::mem::size_of::<CGFloat>(),
                    value: NonNull::from(&mut max_v).cast(),
                },
            ];
            // SAFETY: settings point at live CGFloat values of declared size.
            let ps = unsafe { CTParagraphStyle::new(settings.as_ptr(), settings.len()) };
            // SAFETY: valid range and CoreText attributes.
            unsafe {
                CFMutableAttributedString::set_attribute(
                    s,
                    range,
                    Some(kCTFontAttributeName),
                    Some(font.as_ref()),
                );
                CFMutableAttributedString::set_attribute(
                    s,
                    range,
                    Some(kCTParagraphStyleAttributeName),
                    Some(ps.as_ref()),
                );
            }
            attr
        };

        let whole = CFRange {
            location: 0,
            length: 0,
        };
        let measure_with_deficit = |attr: &CFMutableAttributedString,
                                    lh: CGFloat,
                                    max_lh: CGFloat| {
            // SAFETY: valid attributed string, framesetter, and constraints.
            unsafe {
                let fs = CTFramesetter::with_attributed_string(attr);
                let sug = fs.suggest_frame_size_with_constraints(
                    whole,
                    None,
                    CGSize::new(300.0, CGFloat::MAX),
                    std::ptr::null_mut(),
                );
                let deficit = last_line_height_deficit(&fs, whole, 300.0, sug.height, lh, max_lh);
                (sug.height, deficit)
            }
        };

        // Pin a system-bundled CJK fallback (STHeitiSC-Light) in the cascade
        // list alongside the default system UI fonts so English-locale runners
        // (whose default Han fallback can match SFNS metrics) still exercise
        // the non-zero CoreText last-line shortfall path deterministically.
        let with_cjk_fallback = |font: &CTFont, size: CGFloat| {
            let fb_name = CFString::from_static_str("STHeitiSC-Light");
            // SAFETY: valid system font name and positive size.
            let fb = unsafe { CTFont::with_name(&fb_name, size, std::ptr::null()) };
            // SAFETY: valid font reference.
            let descriptors = [unsafe { fb.font_descriptor() }];
            let list = CFArray::from_retained_objects(&descriptors);
            // SAFETY: immutable CoreText attribute constant.
            let key = unsafe { kCTFontCascadeListAttribute };
            let attributes =
                CFDictionary::<CFString, CFType>::from_slices(&[key], &[list.as_ref()]);
            // SAFETY: cascade-list attribute has documented type; size 0 keeps primary size.
            unsafe {
                let descriptor = CTFontDescriptor::with_attributes(attributes.as_opaque());
                font.copy_with_attributes(0.0, std::ptr::null(), Some(&descriptor))
            }
        };
        let sys13_cjk = with_cjk_fallback(&sys13, 13.0);
        let sys22_cjk = with_cjk_fallback(&sys22, 22.0);
        let sys28_cjk = with_cjk_fallback(&sys28, 28.0);

        let mut observed_shortfall = false;
        for (font, lh) in [
            (&sys13, 16.0),
            (&sys22, 26.0),
            (&sys28, 33.0),
            (&sys13_cjk, 16.0),
            (&sys22_cjk, 26.0),
            (&sys28_cjk, 33.0),
        ] {
            let (sug_cjk, deficit_cjk) =
                measure_with_deficit(&make_attr("用于新对话。", font, lh, lh), lh, lh);
            assert!(
                ((sug_cjk + deficit_cjk) - lh).abs() < 0.01,
                "lh={lh} single CJK: sug {sug_cjk} + deficit {deficit_cjk}"
            );
            if sug_cjk < lh - 0.01 {
                assert!(
                    deficit_cjk > 0.0,
                    "lh={lh} single CJK undermeasured ({sug_cjk}) without positive deficit"
                );
                observed_shortfall = true;
            }

            let (sug_two, deficit_two) = measure_with_deficit(
                &make_attr("2 个模型\n暂时无法读取额度", font, lh, lh),
                lh,
                lh,
            );
            assert!(
                ((sug_two + deficit_two) - 2.0 * lh).abs() < 0.01,
                "lh={lh} two-line CJK: sug {sug_two} + deficit {deficit_two}"
            );
            if sug_two < 2.0 * lh - 0.01 {
                assert!(
                    deficit_two > 0.0,
                    "lh={lh} two-line CJK undermeasured ({sug_two}) without positive deficit"
                );
                observed_shortfall = true;
            }

            let (sug_mix, deficit_mix) =
                measure_with_deficit(&make_attr("2 个模型", font, lh, lh), lh, lh);
            assert!(
                (sug_mix - lh).abs() < 0.01 && deficit_mix.abs() < 0.01,
                "lh={lh} mixed: sug {sug_mix}, deficit {deficit_mix}"
            );
        }
        assert!(
            observed_shortfall,
            "expected at least one of 13/16, 22/26, 28/33 to undermeasure pure CJK"
        );

        // 13/16 with a 20.5pt inline attachment (ascent 16.4, descent 4.1,
        // maxLH = 20.5) on line 0 and plain ASCII on line 1: CoreText suggests
        // exact 36.0pt and deficit must stay 0.0 (not 0.5pt).
        unsafe extern "C-unwind" fn att_ascent(_: NonNull<c_void>) -> CGFloat {
            16.4
        }
        unsafe extern "C-unwind" fn att_descent(_: NonNull<c_void>) -> CGFloat {
            4.1
        }
        unsafe extern "C-unwind" fn att_width(_: NonNull<c_void>) -> CGFloat {
            20.0
        }
        static ATT_CBS: CTRunDelegateCallbacks = CTRunDelegateCallbacks {
            version: kCTRunDelegateCurrentVersion as CFIndex,
            dealloc: None,
            getAscent: Some(att_ascent),
            getDescent: Some(att_descent),
            getWidth: Some(att_width),
        };
        // SAFETY: static callbacks, sentinel pointer never dereferenced.
        let delegate =
            unsafe { CTRunDelegate::new(NonNull::from(&ATT_CBS), std::ptr::dangling_mut()) }
                .expect("CTRunDelegate");
        let att_attr = make_attr("\u{fffc} abc\nHello", &sys13, 16.0, 20.5);
        // SAFETY: valid mutable attributed string and placeholder range.
        unsafe {
            CFMutableAttributedString::set_attribute(
                Some(&*att_attr),
                CFRange {
                    location: 0,
                    length: 1,
                },
                Some(kCTRunDelegateAttributeName),
                Some(delegate.as_ref()),
            );
        }
        let (sug_att, deficit_att) = measure_with_deficit(&att_attr, 16.0, 20.5);
        assert!(
            (sug_att - 36.0).abs() < 0.01 && deficit_att.abs() < 0.01,
            "20.5pt attachment + ASCII: sug={sug_att}, deficit={deficit_att}"
        );

        // 22/26 (maxLH = 36) with a 30pt span on line 0 and pure CJK on line 1:
        // CoreText suggests 60.0pt (35 + 25), lacking exactly 1.0pt -> 61.0pt.
        let mixed_30_cjk = make_attr("Big\n用于新对话。", &sys22, 26.0, 36.0);
        let mixed_30_asc = make_attr("Big\nHello", &sys22, 26.0, 36.0);
        // SAFETY: valid mutable attributed strings and UTF-16 ranges.
        unsafe {
            let big = CFRange {
                location: 0,
                length: 3,
            };
            CFMutableAttributedString::set_attribute(
                Some(&*mixed_30_cjk),
                big,
                Some(kCTFontAttributeName),
                Some(sys30.as_ref()),
            );
            CFMutableAttributedString::set_attribute(
                Some(&*mixed_30_asc),
                big,
                Some(kCTFontAttributeName),
                Some(sys30.as_ref()),
            );
        }
        let (sug_30_cjk, deficit_30_cjk) = measure_with_deficit(&mixed_30_cjk, 26.0, 36.0);
        let (sug_30_asc, deficit_30_asc) = measure_with_deficit(&mixed_30_asc, 26.0, 36.0);
        assert!(
            deficit_30_asc.abs() < 0.01,
            "30pt + ASCII expected 0 deficit, got {deficit_30_asc}"
        );
        assert!(
            ((sug_30_cjk + deficit_30_cjk) - sug_30_asc).abs() < 0.01,
            "30pt + CJK sug({sug_30_cjk}) + deficit({deficit_30_cjk}) should equal ASCII sug({sug_30_asc})"
        );
        if sug_30_cjk < sug_30_asc - 0.01 {
            assert!(
                (deficit_30_cjk - (sug_30_asc - sug_30_cjk)).abs() < 0.01,
                "30pt + CJK deficit should be exact integer shortfall, got {deficit_30_cjk}"
            );
        }
    }
}

#[cfg(test)]
mod language_ranges_tests {
    use super::language_ranges;

    fn tagged(text: &str, language: &str) -> Vec<String> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        language_ranges(text, language)
            .into_iter()
            .map(|r| String::from_utf16(&utf16[r]).unwrap())
            .collect()
    }

    #[test]
    fn latin_text_gets_no_language_in_english_and_cjk_languages() {
        for language in ["en", "zh", "ja", "ko"] {
            assert!(tagged("Hello, world! 42 café", language).is_empty());
        }
    }

    #[test]
    fn cjk_text_gets_the_language_with_the_punctuation_around_it() {
        assert_eq!(
            tagged("Use “中文，排版” here, and 日本語の「かな」.", "zh"),
            [" “中文，排版” ", " 日本語の「かな」."]
        );
        assert_eq!(tagged("NSH框架v1", "zh"), ["框架"]);
        // Both quotes of a pair, though one only touches Latin.
        assert_eq!(tagged("“NSH” 是框架…", "zh"), ["“", "” 是框架…"]);
        assert_eq!(tagged("第①章 Ⅳ号", "ja"), ["第①章 Ⅳ号"]);
        // Without CJK, the quotes are Latin ones.
        assert!(tagged("“NSH” — ½", "zh").is_empty());
        assert_eq!(tagged("한국어 text", "ko"), ["한국어 "]);
    }

    #[test]
    fn hard_breaks_separate_cjk_language_ranges() {
        for language in ["en", "zh", "ja", "ko"] {
            assert_eq!(tagged("a中\n\n\n\u{200b}", language), ["中"]);
            assert_eq!(tagged("a中\n\n\n文。", language), ["中", "文。"]);
            for separator in [
                "\r", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
            ] {
                let text = format!("a𠀀{separator}中");
                assert_eq!(tagged(&text, language), ["𠀀", "中"]);
            }
        }
    }

    #[test]
    fn variation_selectors_stay_with_their_han_character() {
        // 葛 with an ideographic variation selector (a supplementary-plane
        // character, two UTF-16 units) and a standard variation selector.
        let text = "a 葛\u{E0100}b 神\u{FE00}c";
        assert_eq!(tagged(text, "ja"), [" 葛\u{E0100}", " 神\u{FE00}"]);
    }

    #[test]
    fn other_languages_tag_the_whole_text() {
        assert_eq!(tagged("fi İstanbul", "tr"), ["fi İstanbul"]);
        assert_eq!(tagged("бб", "sr"), ["бб"]);
        assert!(tagged("", "tr").is_empty());
    }
}

#[cfg(test)]
mod hard_break_clamp_tests {
    use super::*;

    fn runs_info(line: &CTLine) -> Vec<(CFIndex, CFIndex, bool)> {
        let token: *const CFString = ellipsis_key();
        // SAFETY: valid line.
        unsafe {
            let runs = line.glyph_runs();
            (0..runs.count())
                .map(|i| {
                    let r = &*runs.value_at_index(i).cast::<CTRun>();
                    let sr = r.string_range();
                    (
                        sr.location,
                        sr.location + sr.length,
                        r.attributes().contains_ptr_key(token.cast()),
                    )
                })
                .collect()
        }
    }

    fn attributed(text: &str) -> CFRetained<CFAttributedString> {
        let font_name = CFString::from_str("Helvetica");
        // SAFETY: font by name, no matrix.
        let font = unsafe { CTFont::with_name(&font_name, 16.0, std::ptr::null()) };
        let attrs = CFDictionary::<CFString, CFType>::from_slices(
            // SAFETY: static CoreText key.
            &[unsafe { kCTFontAttributeName }],
            &[font.as_ref()],
        );
        let text = CFString::from_str(text);
        // SAFETY: fresh attributed string with valid attributes.
        unsafe { CFAttributedString::new(None, Some(&text), Some(attrs.as_opaque())) }.unwrap()
    }

    #[test]
    fn clamped_last_line_keeps_offsets_and_bounds_runs() {
        let s = attributed("Line one two three\nSecond para here");
        for width in [200.0, 60.0, 34.0, 20.0] {
            // SAFETY: valid source.
            let ts = unsafe { CTFramesetter::with_attributed_string(&s).typesetter() };
            let l =
                clamped_last_line(&s, &ts, 13, nsh_core::EllipsizeMode::Tail, 17, width).unwrap();
            let info = runs_info(&l);
            let tokens = info.iter().filter(|r| r.2).count();
            assert_eq!(tokens, 1, "one token at width {width}: {info:?}");
            for &(a, b, is_token) in &info {
                if !is_token {
                    assert!(
                        a >= 13 && b <= 18,
                        "non-token run out of bounds at {width}: {info:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn clamped_last_line_leaves_soft_wrap_only_text_on_original_path() {
        for text in [
            "The quick brown fox jumps over the lazy dog",
            "The quick brown fox jumps over the lazy dog\n",
            "The quick brown fox jumps over the lazy dog\r\n",
        ] {
            cut_as_a_whole(text);
        }
    }

    fn cut_as_a_whole(text: &str) {
        let s = attributed(text);
        // SAFETY: valid source and framesetter.
        let ts = unsafe { CTFramesetter::with_attributed_string(&s).typesetter() };
        // SAFETY: valid line and range.
        let base = unsafe {
            ts.line(CFRange {
                location: 0,
                length: text.len() as CFIndex,
            })
        };
        let token = unsafe { ellipsis_token(&s, 10) };
        let expected = unsafe {
            base.truncated_line(
                60.0,
                objc2_core_text::CTLineTruncationType::End,
                Some(&token),
            )
        }
        .unwrap();
        let got = clamped_last_line(&s, &ts, 0, nsh_core::EllipsizeMode::Tail, 10, 60.0).unwrap();
        // SAFETY: valid lines.
        let (w1, w2) = unsafe {
            (
                got.typographic_bounds(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                expected.typographic_bounds(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
            )
        };
        assert!((w1 - w2).abs() < 1e-6, "width {w1} vs {w2}");
        assert_eq!(runs_info(&got), runs_info(&expected), "{text:?}");
        assert!(line_has_ellipsis_token(&got), "{text:?}");
    }

    #[test]
    fn clamped_last_line_strips_space_before_break() {
        let s = attributed("First \nSecond");
        // SAFETY: valid source.
        let ts = unsafe { CTFramesetter::with_attributed_string(&s).typesetter() };
        let l = clamped_last_line(&s, &ts, 0, nsh_core::EllipsizeMode::Tail, 4, 200.0).unwrap();
        for (a, b, is_token) in runs_info(&l) {
            if !is_token {
                assert!(a >= 0 && b <= 5, "space before break drawn: {a}..{b}");
            }
        }
    }

    #[test]
    fn segment_content_end_finds_every_mandatory_break_kind() {
        for sep in [
            "\n", "\r", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let s = attributed(&format!("abc{sep}def"));
            assert_eq!(segment_content_end(&s, 0), 3, "{sep:?}");
            assert_eq!(segment_content_end(&s, 3), 3, "from break {sep:?}");
        }
        let plain = attributed("no breaks here");
        assert_eq!(segment_content_end(&plain, 2), 14);
    }
}
