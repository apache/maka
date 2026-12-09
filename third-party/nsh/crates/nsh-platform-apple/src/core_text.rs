use std::{ptr::NonNull, sync::OnceLock};

use nsh_core::TextAlign;
use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFIndex, CFMutableAttributedString, CFRange, CFRetained,
    CFString, CFType, CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGColor, CGContext, CGLineCap, CGPath};
use objc2_core_text::{
    CTFont, CTFontSymbolicTraits, CTFramesetter, CTLine, CTRun, kCTFontAttributeName,
    kCTRunDelegateAttributeName,
};

struct CFStringKey(CFRetained<CFString>);
// SAFETY: CFStrings are immutable and thread-safe.
unsafe impl Send for CFStringKey {}
// SAFETY: as above.
unsafe impl Sync for CFStringKey {}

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

/// Set the OpenType weight coordinate on the selected primary and fallback
/// faces, where they have a `wght` axis. Static faces retain the platform's
/// trait-based matching.
pub fn with_weights(
    mut font: CFRetained<CTFont>,
    fallbacks: &mut [CFRetained<CTFont>],
    weight: u16,
) -> CFRetained<CTFont> {
    with_weight(&mut font, weight);
    for fallback in fallbacks {
        with_weight(fallback, weight);
    }
    font
}

fn with_weight(font: &mut CFRetained<CTFont>, weight: u16) {
    use objc2_core_foundation::CFNumber;
    use objc2_core_text::{
        kCTFontVariationAxisIdentifierKey, kCTFontVariationAxisMaximumValueKey,
        kCTFontVariationAxisMinimumValueKey,
    };
    // SAFETY: CoreText returns an array of axis dictionaries with string
    // keys and numeric identifiers and bounds. The descriptor copy changes
    // only the specified axis; size and matrix remain those of the font.
    unsafe {
        if let Some(axes) = font.variation_axes() {
            let axes: &objc2_core_foundation::CFArray<CFDictionary<CFString, CFType>> =
                axes.cast_unchecked();
            for axis in axes.iter() {
                let number = |key: &CFString| axis.get(key)?.downcast::<CFNumber>().ok();
                let Some(id) = number(kCTFontVariationAxisIdentifierKey) else {
                    continue;
                };
                if id.as_i32() != Some(i32::from_be_bytes(*b"wght")) {
                    continue;
                }
                let Some(min) =
                    number(kCTFontVariationAxisMinimumValueKey).and_then(|n| n.as_cgfloat())
                else {
                    break;
                };
                let Some(max) =
                    number(kCTFontVariationAxisMaximumValueKey).and_then(|n| n.as_cgfloat())
                else {
                    break;
                };
                let descriptor = font
                    .font_descriptor()
                    .copy_with_variation(&id, (weight as CGFloat).clamp(min, max));
                *font = font.copy_with_attributes(0.0, std::ptr::null(), Some(&descriptor));
                return;
            }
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

/// One decoration line centered on `y` (y-up), `style` as encoded by the
/// text engine: solid, double, dotted, dashed, wavy.
pub fn stroke_decoration(
    cx: &CGContext,
    color: &CGColor,
    style: i32,
    x: CGFloat,
    y: CGFloat,
    width: CGFloat,
    thickness: CGFloat,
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
            let pattern = [thickness * 3.0, thickness * 2.0];
            // SAFETY: a two-element pattern.
            unsafe { CGContext::set_line_dash(c, 0.0, pattern.as_ptr(), 2) };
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

/// How much more room the truncated last line `shown` needs above and below
/// its baseline than `set`, the line a frame typeset in its place (`(0, 0)`
/// when it needs none). A head or middle ellipsis keeps the end of the
/// text: a larger font or a taller attachment there is not on `set`.
/// Measuring and laying out a text both ask this, so the box a text
/// measures holds the line it draws.
///
/// # Safety
///
/// `set` and `shown` must be valid lines typeset from `source` (`shown`
/// may hold an ellipsis token marked with [`ellipsis_key`]).
pub unsafe fn truncated_line_growth(
    source: &CFAttributedString,
    set: &CTLine,
    shown: &CTLine,
) -> (CGFloat, CGFloat) {
    // Most truncated lines keep only fonts the set line has.
    // SAFETY: valid lines.
    if !unsafe { reaches_past(shown, set) } {
        return (0.0, 0.0);
    }
    // Compared where a frame places each, under the text's paragraph
    // style: a fixed `lineHeight` keeps a larger font from growing a line
    // (as on any other line), a taller attachment raises that bound.
    // SAFETY: the caller's guarantees.
    let (up, down) = unsafe { line_slot(source, set) };
    // SAFETY: as above.
    let (shown_up, shown_down) = unsafe { line_slot(source, shown) };
    ((shown_up - up).max(0.0), (shown_down - down).max(0.0))
}

/// Whether `line` reaches further above or below its baseline than `than`
/// (its ascent, descent or leading: the largest of its runs').
///
/// # Safety
///
/// Both must be valid lines.
pub unsafe fn reaches_past(line: &CTLine, than: &CTLine) -> bool {
    let bounds = |line: &CTLine| {
        let (mut ascent, mut descent, mut leading) = (0.0, 0.0, 0.0);
        // SAFETY: a valid line (the caller's guarantee) and out pointers.
        unsafe { line.typographic_bounds(&mut ascent, &mut descent, &mut leading) };
        (ascent, descent, leading)
    };
    const EPSILON: CGFloat = 1e-3;
    let (a, d, l) = bounds(line);
    let (ascent, descent, leading) = bounds(than);
    a > ascent + EPSILON || d > descent + EPSILON || l > leading + EPSILON
}

/// How far above and below its baseline a frame sets a line holding the
/// characters of `line` (the ellipsis token's included).
///
/// # Safety
///
/// As [`truncated_line_growth`].
unsafe fn line_slot(source: &CFAttributedString, line: &CTLine) -> (CGFloat, CGFloat) {
    let string = CFMutableAttributedString::new(None, 0).expect("CFAttributedStringCreateMutable");
    let token: *const CFString = ellipsis_key();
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
        let breaks = matches!(unit, 0x0b | 0x0c | 0x2028)
            || char::from_u32(unit.into())
                .is_some_and(|c| unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::B);
        if breaks {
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
    // SAFETY: a valid attributed string, path and whole-string ranges; one
    // origin read into a one-point buffer when the frame has a line.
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
            return (0.0, 0.0);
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
        (up, size.height - up)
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

/// Height CoreText omitted from the last line of `range` when a fixed
/// `line_height` hit its natural-line-height fast path and the last line
/// fell back to a font with a smaller descent than the base font.
///
/// `max_line_height` is the paragraph style's `MaximumLineHeight` (equal to
/// `line_height` unless a tall inline attachment raised it). When
/// `max_line_height <= line_height`, every non-final line advances by exact
/// `line_height`, so an `height` that is already an integer multiple of
/// `line_height` cannot have a shortfall and skips `CTFrame` creation in
/// O(1).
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
    if line_height <= 0.0 || height <= 0.0 || width <= 0.0 {
        return 0.0;
    }
    if height < line_height {
        return line_height - height;
    }
    let uniform_step = max_line_height <= line_height + 1e-4;
    if uniform_step {
        let nearest = (height / line_height).round() * line_height;
        if (height - nearest).abs() < 1e-2 {
            return 0.0;
        }
    }
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height));
    // SAFETY: caller guarantees `framesetter` and `range` are valid; `rect`
    // has positive finite dimensions.
    unsafe {
        let path = CGPath::with_rect(rect, std::ptr::null());
        let frame = framesetter.frame(range, &path, None);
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
            return (count as CGFloat * line_height - height).max(0.0);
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
        let tops = fixed_line_tops(height, line_height, max_line_height, &origins_y, &bounds);
        let last_top = tops.last().copied().unwrap_or(height);
        (line_height - last_top).max(0.0)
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
/// scripts get it, with the punctuation, symbols and spaces next to them;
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
        } else if c.is_alphabetic() || c.is_ascii_digit() {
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
        use objc2_core_text::{
            CTFontUIFontType, CTParagraphStyle, CTParagraphStyleSetting, CTParagraphStyleSpecifier,
            kCTParagraphStyleAttributeName,
        };

        let sys_font = |size: CGFloat| {
            // SAFETY: valid system UI font request.
            unsafe {
                CTFont::new_ui_font_for_language(CTFontUIFontType::System, size, None)
                    .expect("system UI font")
            }
        };
        let sys13 = sys_font(13.0);
        let sys14 = sys_font(14.0);
        let sys16 = sys_font(16.0);
        let sys22 = sys_font(22.0);
        let sys28 = sys_font(28.0);
        let sys30 = sys_font(30.0);

        // Tight matching: only the font's exact natural rounded integer height matches.
        assert!(is_near_natural_line_height(&sys13, 16.0));
        assert!(!is_near_natural_line_height(&sys13, 14.0));
        assert!(!is_near_natural_line_height(&sys13, 15.0));
        assert!(!is_near_natural_line_height(&sys13, 17.0));
        assert!(!is_near_natural_line_height(&sys13, 20.0));
        assert!(!is_near_natural_line_height(&sys13, 16.5));
        assert!(!is_near_natural_line_height(&sys13, 0.0));
        assert!(is_near_natural_line_height(&sys14, 17.0));
        assert!(!is_near_natural_line_height(&sys14, 15.0));
        assert!(!is_near_natural_line_height(&sys14, 16.0));
        assert!(is_near_natural_line_height(&sys16, 18.0));
        assert!(!is_near_natural_line_height(&sys16, 19.0));
        assert!(!is_near_natural_line_height(&sys16, 20.0));
        assert!(is_near_natural_line_height(&sys22, 26.0));
        assert!(!is_near_natural_line_height(&sys22, 25.0));
        assert!(!is_near_natural_line_height(&sys22, 27.0));
        assert!(is_near_natural_line_height(&sys28, 33.0));
        assert!(!is_near_natural_line_height(&sys28, 32.0));
        assert!(!is_near_natural_line_height(&sys28, 34.0));
        // Fonts with leading >= 1pt (e.g. Times New Roman 28pt) still take the
        // fast path at round(ascent) + round(descent), excluding leading.
        let times_name = CFString::from_static_str("Times New Roman");
        // SAFETY: valid font name and positive size.
        let times28 = unsafe { CTFont::with_name(&times_name, 28.0, std::ptr::null()) };
        // SAFETY: valid font reference.
        let (ta, td, tl) = unsafe { (times28.ascent(), times28.descent(), times28.leading()) };
        let times_natural = ta.round() + td.round();
        assert!(is_near_natural_line_height(&times28, times_natural));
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

        // Check 13/16, 22/26, and 28/33. On newer macOS (where 13pt PingFang
        // matches SFNS metrics), 22/26 and 28/33 still reliably undermeasure,
        // so asserting deficit > 0.0 whenever sug < expected (and requiring at
        // least one size to undermeasure) prevents a vacuous pass.
        let mut observed_shortfall = false;
        for (font, lh) in [(&sys13, 16.0), (&sys22, 26.0), (&sys28, 33.0)] {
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
