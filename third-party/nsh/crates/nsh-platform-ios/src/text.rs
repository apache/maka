//! CoreText text engine: typesets on the engine thread, draws on the main
//! thread from finished `CTLine`s, so every text is laid out once.

use std::{cell::RefCell, ffi::c_void, ops::Range, ptr::NonNull, sync::Arc};

use nsh_core::{
    Affinity, AttributedText, Color, EllipsizeMode, FamilyName, FontFamily, Point, Points,
    ResolvedTextStyle, Size, TextAlign, TextEngine, TextLayout, TextPosition,
};
use nsh_platform_apple::{
    core_text::{
        DeviceScale, TruncationGrowthCache, background_key, clamped_last_line,
        cuts_before_paragraph, decoration_key, ellipsis_key, ellipsis_reaching_past,
        ellipsis_token, fixed_line_tops, is_near_natural_line_height, line_ends_paragraph,
        line_metrics, measure_last_line_deficit, paragraph_is_rtl, placed_line_ascent,
        reaches_past, segment_content_end, slant_fallbacks, starts_rtl, strikethrough_key,
        strut_baseline, styled_face, trimmed_line_width, truncated_line_growth, truncated_line_x,
        underline_key,
    },
    generations::Generations,
};
use objc2::rc::Retained;
use objc2_core_foundation::{
    CFArray, CFAttributedString, CFDictionary, CFIndex, CFMutableAttributedString, CFNumber,
    CFRange, CFRetained, CFString, CFType, CFURL, CGFloat, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGColor, CGPath};
use objc2_core_text::{
    CTFont, CTFontDescriptor, CTFontManagerRegisterFontsForURL, CTFontManagerScope, CTFrame,
    CTFramesetter, CTLine, CTLineTruncationType, CTParagraphStyle, CTParagraphStyleSetting,
    CTParagraphStyleSpecifier, CTRun, CTRunDelegate, CTRunDelegateCallbacks, CTRunStatus,
    CTTextAlignment, CTTypesetter, CTWritingDirection, kCTBaselineOffsetAttributeName,
    kCTFontAttributeName, kCTFontCascadeListAttribute, kCTFontFamilyNameAttribute,
    kCTFontFeatureSettingsAttribute, kCTFontOpenTypeFeatureTag, kCTFontOpenTypeFeatureValue,
    kCTFontTraitsAttribute, kCTFontWeightTrait, kCTForegroundColorAttributeName,
    kCTKernAttributeName, kCTLanguageAttributeName, kCTParagraphStyleAttributeName,
    kCTRunDelegateAttributeName, kCTRunDelegateCurrentVersion,
};
use objc2_ui_kit::{
    UIFont, UIFontWeight, UIFontWeightBlack, UIFontWeightBold, UIFontWeightHeavy,
    UIFontWeightLight, UIFontWeightMedium, UIFontWeightRegular, UIFontWeightSemibold,
    UIFontWeightThin, UIFontWeightUltraLight,
};

/// Identifies a font: size bits, weight, family, italic, OpenType features,
/// variable font axes.
type FontKey = (
    u32,
    u16,
    Option<FontFamily>,
    bool,
    u8,
    nsh_core::FontFeatureSettings,
    nsh_core::FontVariationSettings,
);

/// Caches fonts, two generations of 64 ([`Generations`]): an app animating
/// `fontSize` would otherwise grow it without limit, and clearing it when
/// full would make the fonts every other text uses again.
#[derive(Default)]
struct FontCache {
    fonts: RefCell<Generations<FontKey, CFRetained<CTFont>, 64>>,
}

impl FontCache {
    /// The key of `style`'s font.
    fn key(style: &ResolvedTextStyle) -> FontKey {
        (
            style.font_size.0.to_bits(),
            style.font_weight,
            style.font_family,
            style.italic,
            style.font_variant.0,
            style.font_feature_settings,
            style.font_variation_settings,
        )
    }

    fn get(&self, style: &ResolvedTextStyle) -> CFRetained<CTFont> {
        self.fonts
            .borrow_mut()
            .get_or_insert_with(Self::key(style), || make_font(style))
    }

    fn clear(&self) {
        self.fonts.borrow_mut().clear();
    }
}

pub(crate) fn make_font(style: &ResolvedTextStyle) -> CFRetained<CTFont> {
    let (font, fallbacks) = style
        .font_family
        .and_then(|family| listed_fonts(&family.name(), style))
        .unwrap_or_else(|| {
            let font = system_font(style.font_size.0 as CGFloat, style.font_weight);
            (
                styled_face(font, FamilyName::System, style, false),
                Vec::new(),
            )
        });
    // CoreText does not propagate the primary font's features to a custom
    // cascade. Apply explicit settings to those fonts too.
    let fallbacks = if style.font_feature_settings == Default::default() {
        fallbacks
    } else {
        fallbacks
            .into_iter()
            .map(|font| with_features(font, style))
            .collect()
    };
    with_cascade(with_features(font, style), &fallbacks)
}

/// The fonts of a `fontFamily` list ([`nsh_core::font_families`]): the
/// first family the system has, and the others it has, which CoreText
/// takes the characters the first lacks from ([`with_cascade`]). `None`
/// (logged) when it has none of them.
fn listed_fonts(
    list: &str,
    style: &ResolvedTextStyle,
) -> Option<(CFRetained<CTFont>, Vec<CFRetained<CTFont>>)> {
    let size = style.font_size.0 as CGFloat;
    let weight = style.font_weight;
    let mut first = None;
    let mut fallbacks = Vec::new();
    nsh_core::for_each_font_family(list, |family| {
        let font = match family {
            FamilyName::Named(name) => family_font(name, size, weight),
            generic => Some(generic_font(generic, size, weight)),
        };
        if let Some(font) = font {
            let font = styled_face(font, family, style, first.is_some());
            if first.is_none() {
                first = Some(font);
            } else {
                fallbacks.push(font);
            }
        }
    });
    let Some(first) = first else {
        log::warn!("font family `{list}` is not available; using the system font");
        return None;
    };
    Some((first, fallbacks))
}

/// `font` with `fallbacks` as its cascade list
/// (`kCTFontCascadeListAttribute`): a character `font` lacks is taken from
/// the first of them that has it, before the system's fallback fonts.
fn with_cascade(font: CFRetained<CTFont>, fallbacks: &[CFRetained<CTFont>]) -> CFRetained<CTFont> {
    if fallbacks.is_empty() {
        return font;
    }
    // SAFETY: valid fonts.
    let descriptors: Vec<CFRetained<CTFontDescriptor>> = fallbacks
        .iter()
        .map(|f| unsafe { f.font_descriptor() })
        .collect();
    let list = CFArray::from_retained_objects(&descriptors);
    // SAFETY: an immutable CoreText constant.
    let key = unsafe { kCTFontCascadeListAttribute };
    let attributes = CFDictionary::<CFString, CFType>::from_slices(&[key], &[list.as_ref()]);
    // SAFETY: the attribute's value has the type CoreText documents; size 0
    // and a null matrix keep the font's.
    unsafe {
        let descriptor = CTFontDescriptor::with_attributes(attributes.as_opaque());
        font.copy_with_attributes(0.0, std::ptr::null(), Some(&descriptor))
    }
}

/// `font` with the effective OpenType feature settings.
fn with_features(font: CFRetained<CTFont>, style: &ResolvedTextStyle) -> CFRetained<CTFont> {
    let features: Vec<CFRetained<CFDictionary<CFString, CFType>>> = style
        .font_feature_settings
        .effective(style.font_variant)
        .map(|(tag, value)| {
            let tag = CFString::from_str(
                std::str::from_utf8(&tag).expect("validated ASCII OpenType tag"),
            );
            let value = CFNumber::new_i64(i64::from(value));
            // SAFETY: immutable CoreText constants.
            let keys = unsafe { [kCTFontOpenTypeFeatureTag, kCTFontOpenTypeFeatureValue] };
            CFDictionary::from_slices(&keys, &[tag.as_ref(), value.as_ref()])
        })
        .collect();
    if features.is_empty() {
        return font;
    }
    let features = CFArray::from_retained_objects(&features);
    // SAFETY: an immutable CoreText constant.
    let key = unsafe { kCTFontFeatureSettingsAttribute };
    let attributes = CFDictionary::<CFString, CFType>::from_slices(&[key], &[features.as_ref()]);
    // SAFETY: attribute values have the types CoreText documents; size 0
    // and a null matrix keep the font's.
    unsafe {
        let descriptor = CTFontDescriptor::with_attributes(attributes.as_opaque());
        font.copy_with_attributes(0.0, std::ptr::null(), Some(&descriptor))
    }
}

/// The font of `style` as a `UIFont` (toll-free bridged with `CTFont`), for
/// UIKit text views such as inputs.
pub(crate) fn ui_font(style: &ResolvedTextStyle) -> Retained<UIFont> {
    let font = make_font(style);
    let ptr = CFRetained::into_raw(font).as_ptr().cast::<UIFont>();
    // SAFETY: toll-free bridging; ownership of the +1 reference moves over.
    unsafe { Retained::from_raw(ptr).expect("non-null font") }
}

/// A CSS generic family (`font-mono`, `font-serif`): the system font or
/// one of its designs.
fn generic_font(family: FamilyName<'_>, size: CGFloat, weight: u16) -> CFRetained<CTFont> {
    use objc2_ui_kit::{
        UIFontDescriptorSystemDesign, UIFontDescriptorSystemDesignRounded,
        UIFontDescriptorSystemDesignSerif,
    };
    let design: &UIFontDescriptorSystemDesign = match family {
        FamilyName::Monospace => {
            return bridge(UIFont::monospacedSystemFontOfSize_weight(
                size,
                font_weight(weight),
            ));
        }
        // SAFETY: immutable UIKit constants.
        FamilyName::Serif => unsafe { UIFontDescriptorSystemDesignSerif },
        FamilyName::Rounded => unsafe { UIFontDescriptorSystemDesignRounded },
        _ => return system_font(size, weight),
    };
    let base = UIFont::systemFontOfSize_weight(size, font_weight(weight));
    // SAFETY: a plain getter of a valid font.
    let descriptor = unsafe { base.fontDescriptor() };
    let font = descriptor
        .fontDescriptorWithDesign(design)
        .map(|d| UIFont::fontWithDescriptor_size(&d, size))
        .unwrap_or(base);
    bridge(font)
}

/// A `UIFont` as the `CTFont` it is (toll-free bridged).
fn bridge(font: Retained<UIFont>) -> CFRetained<CTFont> {
    let ptr = Retained::into_raw(font).cast::<CTFont>();
    // SAFETY: toll-free bridging; ownership of the +1 reference moves over.
    unsafe { CFRetained::from_raw(NonNull::new(ptr).expect("non-null font")) }
}

/// A font of an installed or registered family, or `None` if the family
/// does not exist.
fn family_font(family: &str, size: CGFloat, weight: u16) -> Option<CFRetained<CTFont>> {
    let name = CFString::from_str(family);
    let weight = CFNumber::new_cgfloat(font_weight(weight));
    let traits = CFDictionary::<CFString, CFType>::from_slices(
        // SAFETY: immutable CoreText constants.
        &[unsafe { kCTFontWeightTrait }],
        &[weight.as_ref()],
    );
    // SAFETY: immutable CoreText constants.
    let keys = unsafe { [kCTFontFamilyNameAttribute, kCTFontTraitsAttribute] };
    let attributes =
        CFDictionary::<CFString, CFType>::from_slices(&keys, &[name.as_ref(), traits.as_ref()]);
    // SAFETY: attribute values have the types CoreText documents.
    let font = unsafe {
        let descriptor = CTFontDescriptor::with_attributes(attributes.as_opaque());
        CTFont::with_font_descriptor(&descriptor, size, std::ptr::null())
    };
    // An unknown family silently resolves to a default font: detect it.
    // SAFETY: a valid font.
    let resolved = unsafe { font.family_name() }.to_string();
    resolved.eq_ignore_ascii_case(family).then_some(font)
}

/// The system font as a `CTFont`. `UIFont` is toll-free bridged with
/// `CTFont`, and the UIKit constructor is the supported way to get the
/// system font at an arbitrary weight.
fn system_font(size: CGFloat, weight: u16) -> CFRetained<CTFont> {
    let font: Retained<UIFont> = UIFont::systemFontOfSize_weight(size, font_weight(weight));
    let ptr = Retained::into_raw(font).cast::<CTFont>();
    // SAFETY: toll-free bridging; ownership of the +1 reference moves over.
    unsafe { CFRetained::from_raw(NonNull::new(ptr).expect("non-null font")) }
}

fn font_weight(weight: u16) -> UIFontWeight {
    // SAFETY: UIKit's font weight constants are immutable statics.
    unsafe {
        match weight {
            0..=149 => UIFontWeightUltraLight,
            150..=249 => UIFontWeightThin,
            250..=349 => UIFontWeightLight,
            350..=449 => UIFontWeightRegular,
            450..=549 => UIFontWeightMedium,
            550..=649 => UIFontWeightSemibold,
            650..=749 => UIFontWeightBold,
            750..=849 => UIFontWeightHeavy,
            _ => UIFontWeightBlack,
        }
    }
}

pub(crate) fn cg_color(color: Color) -> CFRetained<CGColor> {
    let (r, g, b, a) = color.to_f64();
    CGColor::new_srgb(r, g, b, a)
}

/// The font of the first run of `line`.
fn line_font(line: &CTLine) -> Option<CFRetained<CTFont>> {
    // SAFETY: the line's own run array (of CTRuns) and attribute
    // dictionary, whose font value is a CTFont.
    unsafe {
        let runs = line.glyph_runs();
        if runs.count() == 0 {
            return None;
        }
        let run = &*runs.value_at_index(0).cast::<objc2_core_text::CTRun>();
        let attributes = run.attributes();
        let attributes: &objc2_core_foundation::CFDictionary<CFString, CFType> =
            attributes.cast_unchecked();
        attributes
            .get(kCTFontAttributeName)
            .and_then(|f| f.downcast::<CTFont>().ok())
    }
}

/// Typesetting state of one text content.
pub struct Prepared {
    framesetter: CFRetained<CTFramesetter>,
    /// The frame the last measure typeset, which laying the text out in a
    /// box it holds takes instead of typesetting it again, along with any
    /// cached truncation growth. The engine measures and lays a text out on
    /// its own thread, one after the other.
    typesetting: RefCell<Typesetting>,
    string: CFRetained<CFMutableAttributedString>,
    /// String length in UTF-16 units.
    length: CFIndex,
    max_lines: u32,
    ellipsize: EllipsizeMode,
    align: TextAlign,
    rtl: bool,
    writing_direction: Option<bool>,
    text: Arc<str>,
    /// Fixed paragraph `lineHeight` (`0.0`: none).
    line_height: CGFloat,
    /// Paragraph `MaximumLineHeight` (`line_height`, or larger when a tall
    /// inline attachment expands it).
    max_line_height: CGFloat,
    /// Whether `line_height` matches a span font's natural rounded height,
    /// where CoreText can leave a fallback-font last line shorter than
    /// `line_height`.
    may_undermeasure_last_line: bool,
    /// It has CJK punctuation, which CoreText can set narrower than it
    /// breaks a line with ([`Prepared::breaking_width`]).
    compresses_punctuation: bool,
    /// How far the root strut's baseline is below its line's top with a
    /// fixed `lineHeight` (`None`: no fixed line height), in the whole points
    /// CoreText places lines by.
    strut_up: Option<CGFloat>,
    /// How far below that a browser has it on this screen
    /// ([`strut_baseline`]): all lines move by it, down or (negative) up.
    strut_shift: CGFloat,
    /// The root strut font's size.
    strut_size: CGFloat,
    /// Attachments: placeholder offset (UTF-16) and how far its top is
    /// above the baseline (`TextAttachment::ascent`).
    attachments: Vec<(CFIndex, CGFloat)>,
    /// The hard line breaks: UTF-16 offset and length (2 for CRLF), in order.
    breaks: Vec<(CFIndex, CFIndex)>,
    /// `textIndent` of each paragraph's first line (0: none).
    indent: CGFloat,
    /// Every line starts at the left edge whatever the box's width: left
    /// aligned, left to right, with no right-to-left character to start a
    /// right-to-left paragraph.
    flush_left: bool,
    /// Whether the text has at most one non-italic span and no attachments,
    /// making [`TruncationGrowthCache`] valid across widths.
    uniform_style: bool,
}

#[derive(Default)]
struct Typesetting {
    measured: Option<Measured>,
    growth: Option<Box<TruncationGrowthCache>>,
}

/// How far down a measuring frame reaches: taller than any text (a text
/// that does not fit is measured by CoreText instead).
const MEASURE_HEIGHT: CGFloat = 1.0e6;

/// The widest box a measuring frame is typeset in: CoreText suggests
/// sizes within one this wide.
const MEASURE_WIDTH: CGFloat = 1.0e7;

/// The frame a measure typeset, all of the text in a box `width` wide and
/// [`MEASURE_HEIGHT`] tall, and the size it measured.
struct Measured {
    frame: CFRetained<CTFrame>,
    width: CGFloat,
    size: CGSize,
}

impl Measured {
    /// Whether laying the text out `width` wide and `height` tall breaks
    /// and places its lines as this frame did: as wide (or, for lines
    /// that all start at the left edge, at least as wide as its widest
    /// line and no wider than it was measured: the same lines), and tall
    /// enough for all of them.
    fn fits(&self, width: CGFloat, height: CGFloat, flush_left: bool) -> bool {
        let same_lines =
            width == self.width || (flush_left && self.size.width <= width && width <= self.width);
        same_lines && height >= self.size.height
    }
}

/// A finished line and its origin (CoreText's y-up space, from the bottom of
/// the box).
pub(crate) struct LaidLine {
    pub(crate) line: CFRetained<CTLine>,
    pub(crate) origin: CGPoint,
    /// Effective ascent above the baseline when the line was moved to the
    /// root strut or its device pixel, or left unexpanded on CoreText's
    /// natural-line-height fast path (`None`: CoreText's own metrics).
    strut_ascent: Option<CGFloat>,
    /// Its characters in the text (before any ellipsis).
    pub(crate) range: CFRange,
    /// Where its caret positions end: `range`'s end, before a hard break
    /// that ends the line (the caret never goes after it). A truncated
    /// line can display the original text's suffix, up to its full length.
    pub(crate) caret_end: CFIndex,
    /// An ellipsis stands for the text after `range`.
    pub(crate) truncated: bool,
}

/// A laid out line in content coordinates (y down), for hit testing.
pub(crate) struct LineBox<'a> {
    line: &'a LaidLine,
    /// Its characters (`start..end`, the caret positions up to `caret_end`).
    pub(crate) start: usize,
    pub(crate) end: usize,
    caret_end: usize,
    /// The x of its origin.
    x: CGFloat,
    /// As `TextEngine::lines` reports it: ascent, descent and leading high.
    top: CGFloat,
    height: CGFloat,
    width: CGFloat,
}

impl LineBox<'_> {
    /// The x of the caret before character `index`.
    pub(crate) fn x_of(&self, index: usize) -> CGFloat {
        let index = isize::try_from(index).unwrap_or(isize::MAX);
        // SAFETY: a valid line; no secondary offset wanted.
        self.x
            + unsafe {
                self.line
                    .line
                    .offset_for_string_index(index, std::ptr::null_mut())
            }
    }

    /// The caret index nearest to `x`.
    pub(crate) fn index_at(&self, x: CGFloat) -> usize {
        // SAFETY: a valid line.
        let index = unsafe {
            self.line
                .line
                .string_index_for_position(CGPoint::new(x - self.x, 0.0))
        };
        usize::try_from(index)
            .unwrap_or(0)
            .clamp(self.start, self.caret_end)
    }

    /// Fills `spans` with the stretches of x the characters `a..b` cover,
    /// left to right, adjacent ones joined: one per run (bidirectional text
    /// splits a range), through the line's end when the range goes on past
    /// it. The ellipsis token is never covered.
    fn spans(&self, a: usize, b: usize, spans: &mut Vec<(CGFloat, CGFloat)>) {
        let (a, b) = (a as CFIndex, b as CFIndex);
        let (start, end) = (self.start as CFIndex, self.end as CFIndex);
        spans.clear();
        let past = b > end;
        let (a, b) = (a.max(start), b.min(end));
        let (mut text_left, mut text_right) = (CGFloat::INFINITY, CGFloat::NEG_INFINITY);
        let (mut first_rtl, mut last_rtl) = (false, false);
        // SAFETY: the line's own run array (of CTRuns).
        let runs = unsafe { self.line.line.glyph_runs() };
        for i in 0..runs.count() {
            // SAFETY: an index within the array.
            let run = unsafe { &*runs.value_at_index(i).cast::<CTRun>() };
            // SAFETY: a valid run; an immutable key of ours.
            let (range, status, glyphs, token) = unsafe {
                let key: *const CFString = ellipsis_key();
                (
                    run.string_range(),
                    run.status(),
                    run.glyph_count(),
                    run.attributes().contains_ptr_key(key.cast()),
                )
            };
            if token || glyphs <= 0 {
                continue;
            }
            let mut origin = CGPoint::new(0.0, 0.0);
            // SAFETY: one position (the run has a glyph) into a one-point
            // buffer, and the whole run's width.
            let width = unsafe {
                run.positions(
                    CFRange {
                        location: 0,
                        length: 1,
                    },
                    NonNull::from(&mut origin),
                );
                run.typographic_bounds(
                    WHOLE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            let (left, right) = (self.x + origin.x, self.x + origin.x + width);
            let rtl = status.contains(CTRunStatus::RightToLeft);
            text_left = text_left.min(left);
            text_right = text_right.max(right);
            let run_end = range.location + range.length;
            if range.location <= start {
                first_rtl = rtl;
            }
            if run_end >= end {
                last_rtl = rtl;
            }
            let (s, e) = (a.max(range.location), b.min(run_end));
            if s >= e {
                continue;
            }
            // A run's own edges, not the offsets of the characters beyond
            // it, which belong to the next run.
            let edge = |index: CFIndex| {
                if index <= range.location {
                    if rtl { right } else { left }
                } else if index >= run_end {
                    if rtl { left } else { right }
                } else {
                    self.x_of(index as usize)
                }
            };
            let (x1, x2) = (edge(s), edge(e));
            spans.push((x1.min(x2), x1.max(x2)));
        }
        if spans.is_empty() {
            return;
        }
        spans.sort_by(|p, q| p.0.total_cmp(&q.0));
        if past {
            // The line's end is its left side in right-to-left text.
            if first_rtl && last_rtl {
                if let Some(first) = spans.first_mut() {
                    first.0 = text_left;
                }
            } else if let Some(last) = spans.last_mut() {
                last.1 = last.1.max(text_right);
            }
        }
        // `dedup_by` hands each span with the last one kept: touching spans
        // join into it.
        spans.dedup_by(|(left, right), kept| {
            let joins = *left <= kept.1 + 0.01;
            if joins {
                kept.1 = kept.1.max(*right);
            }
            joins
        });
    }

    /// The bottom edge.
    pub(crate) fn bottom(&self) -> CGFloat {
        self.top + self.height
    }
}

/// The index of the line of `lines` holding offset `at` on the side
/// `affinity` says (as [`TextPosition::line`] does for `TextLine`s): the
/// one containing it, the earlier of two for `Upstream` at a wrap; past
/// every line, the last one starting at or before it. `None` without lines.
pub(crate) fn line_of(lines: &[LineBox], at: usize, affinity: Affinity) -> Option<usize> {
    let unit = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    TextPosition::new(unit(at), affinity).line_in(lines.iter().map(|l| unit(l.start)..unit(l.end)))
}

impl CoreTextLayout {
    /// How far right of the box's left edge its lines reach with the
    /// whitespace they end in: the box measures them without it
    /// ([`Prepared::frame_size`]), so a line that wrapped at a space
    /// hangs that space past the box.
    pub(crate) fn hanging_reach(&self) -> CGFloat {
        self.lines.iter().fold(0.0, |reach: CGFloat, line| {
            // SAFETY: the line's own typographic bounds, no out pointers.
            let width = unsafe {
                line.line.typographic_bounds(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            reach.max(line.origin.x + width)
        })
    }

    /// The lines in content coordinates.
    pub(crate) fn boxes(&self) -> Vec<LineBox<'_>> {
        self.lines
            .iter()
            .map(|l| {
                let (mut ascent, mut descent, mut leading) = (0.0, 0.0, 0.0);
                // SAFETY: a valid line and out pointers.
                let width = unsafe {
                    l.line
                        .typographic_bounds(&mut ascent, &mut descent, &mut leading)
                } as CGFloat;
                if let Some(strut) = l.strut_ascent {
                    let total = (ascent + descent + leading).max(self.line_height);
                    ascent = strut;
                    descent = (total - leading - strut).max(0.0);
                }
                let start = usize::try_from(l.range.location).unwrap_or(0);
                let end = if l.truncated {
                    usize::try_from(l.caret_end).unwrap_or(start)
                } else {
                    start.saturating_add(usize::try_from(l.range.length).unwrap_or(0))
                };
                LineBox {
                    line: l,
                    start,
                    end,
                    caret_end: usize::try_from(l.caret_end)
                        .unwrap_or(end)
                        .clamp(start, end),
                    x: l.origin.x,
                    top: self.height - l.origin.y - ascent,
                    height: ascent + descent + leading,
                    width,
                }
            })
            .collect()
    }

    /// The caret position nearest to `point` (content coordinates): the line
    /// at its height (the first above the text, the last below it), then the
    /// caret edge nearest on it. Past the end of a line that continues in
    /// the next (or an ellipsis) the position is the line's end, upstream.
    pub(crate) fn position_at(&self, point: CGPoint) -> TextPosition {
        let lines = self.boxes();
        let Some(l) = lines.iter().find(|l| point.y < l.bottom()).or(lines.last()) else {
            return TextPosition::default();
        };
        let at = l.index_at(point.x);
        // A line ending in a hard break ends before it: the position there
        // is the end of that line, not the start of the next.
        let wrapped = l.caret_end == l.end;
        let affinity = if at == l.end && wrapped && at > l.start {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        TextPosition::new(u32::try_from(at).unwrap_or(u32::MAX), affinity)
    }

    /// The zero-width caret box at `position` (content coordinates). `None`
    /// without lines.
    pub(crate) fn caret_box(&self, position: TextPosition) -> Option<CGRect> {
        let lines = self.boxes();
        let at = usize::try_from(position.offset).unwrap_or(usize::MAX);
        let l = lines.get(line_of(&lines, at, position.affinity)?)?;
        Some(CGRect::new(
            CGPoint::new(l.x_of(at), l.top),
            CGSize::new(0.0, l.height),
        ))
    }

    /// The character under `point` (content coordinates) of the line nearest
    /// to it, if the point is within a few points of that line's glyphs: a
    /// little slack so that a press near a span still hits it.
    pub(crate) fn char_at(&self, point: CGPoint) -> Option<usize> {
        const SLACK: CGFloat = 4.0;
        let lines = self.boxes();
        let mut best: Option<(&LineBox, CGFloat)> = None;
        for l in &lines {
            if point.x < l.x - SLACK || point.x > l.x + l.width + SLACK {
                continue;
            }
            let distance = if point.y < l.top {
                l.top - point.y
            } else if point.y > l.bottom() {
                point.y - l.bottom()
            } else {
                0.0
            };
            if distance <= SLACK && best.is_none_or(|(_, d)| distance < d) {
                best = Some((l, distance));
            }
        }
        let (l, _) = best?;
        let index = l.index_at(point.x);
        // The caret index nearest to the point: the character is the one
        // before it when the point is left of the caret.
        Some(if point.x < l.x_of(index) && index > 0 {
            index - 1
        } else {
            index
        })
    }

    /// The boxes of the UTF-16 range `a..b` on each line it covers (content
    /// coordinates), with whether each holds the range's start and its end.
    pub(crate) fn range_boxes(&self, a: usize, b: usize) -> Vec<(CGRect, bool, bool)> {
        let mut out = Vec::new();
        if a >= b {
            return out;
        }
        let mut spans = Vec::new();
        for l in &self.boxes() {
            if l.end <= a || l.start >= b {
                continue;
            }
            l.spans(a, b, &mut spans);
            out.extend(spans.iter().map(|&(x1, x2)| {
                (
                    CGRect::new(CGPoint::new(x1, l.top), CGSize::new(x2 - x1, l.height)),
                    a >= l.start && a < l.end && x1 <= l.x_of(a) && l.x_of(a) <= x2,
                    b <= l.end && b > l.start && x1 <= l.x_of(b) && l.x_of(b) <= x2,
                )
            }));
        }
        if !out.iter().any(|r| r.1)
            && let Some(first) = out.first_mut()
        {
            first.1 = true;
        }
        if !out.iter().any(|r| r.2)
            && let Some(last) = out.last_mut()
        {
            last.2 = true;
        }
        out
    }
}

/// Finished lines, drawn by [`crate::text_view::TextView`].
pub(crate) struct CoreTextLayout {
    pub(crate) lines: Vec<LaidLine>,
    /// The box's height (lines are placed y up from its bottom).
    pub(crate) height: CGFloat,
    /// Fixed paragraph `lineHeight` (`0.0`: none).
    line_height: CGFloat,
    /// Some run carries a strikethrough or an underline.
    pub(crate) strikethrough: bool,
    /// How far below the box's top its underlines reach (0: none): a
    /// last line's can go under a box sized to its text, and its view
    /// draws them there ([`crate::text_view::TextView`]'s overflow layer).
    pub(crate) underline_bottom: CGFloat,
    /// Top left of each attachment's placeholder (y down), if shown.
    attachments: Vec<Option<(f32, f32)>>,
}

// SAFETY: lines are immutable once created, and CoreText objects are
// thread-safe; they are created on the engine thread and only read (drawn)
// on the main thread.
unsafe impl Send for CoreTextLayout {}
// SAFETY: see `Send`.
unsafe impl Sync for CoreTextLayout {}

/// [`TextEngine`] backed by CoreText.
#[derive(Default)]
pub struct CoreTextEngine {
    fonts: FontCache,
    /// The screen the texts are laid out for.
    scale: DeviceScale,
}

const WHOLE: CFRange = CFRange {
    location: 0,
    length: 0,
};

impl CoreTextEngine {
    /// An engine laying texts out for the screen `scale` follows.
    pub(crate) fn on_screen(scale: DeviceScale) -> Self {
        Self {
            scale,
            ..Self::default()
        }
    }

    /// Where attachment `a` of `text` sits: how far its top is above the
    /// baseline, and its run delegate's ascent and descent
    /// (`TextAttachment::ascent` and `extent` in its placeholder's font).
    fn attachment_metrics(
        &self,
        text: &AttributedText,
        a: &nsh_core::TextAttachment,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> (CGFloat, CGFloat, CGFloat) {
        let style = text
            .span_at(a.index)
            .map_or_else(Default::default, |s| s.style);
        let f = self.fonts.get(&style);
        // SAFETY: a valid font.
        let (ascent, descent, _leading, x) =
            unsafe { (f.ascent(), f.descent(), f.leading(), f.x_height()) };
        let align = alignments.get(a.index);
        let font = if align == nsh_core::VerticalAlign::Baseline {
            nsh_core::FontExtent::default()
        } else {
            nsh_core::FontExtent::new(
                Points(ascent as f32),
                Points(descent as f32),
                Points(x as f32),
            )
        };
        // By its own baseline where it has one (the first baseline of the text in it).
        let top = alignments.ascent(a, font).0 as CGFloat;
        let (up, down) = alignments.extent(a, font);
        let (up, down) = (up.0 as CGFloat, down.0 as CGFloat);
        // A fixed `lineHeight`: CoreText centers a line's own extent in
        // it, so a placeholder smaller than the half-leading box (the CSS
        // strut) would move its line's baseline. Keep at least the strut
        // on both sides; a `middle` attachment taller than the strut grows
        // both sides evenly to stay centered on its text, while other
        // alignments grow only the side they reach past.
        let line_height = line_height(text);
        if line_height <= 0.0 {
            return (top, up, down);
        }
        let strut_font = self.fonts.get(&text.paragraph_strut_or_first());
        // SAFETY: a valid font.
        let (strut_ascent, strut_descent, strut_leading) = unsafe {
            (
                strut_font.ascent(),
                strut_font.descent(),
                strut_font.leading(),
            )
        };
        // CoreText places a fixed-height line's baseline a whole number of
        // points below its top but reports a run delegate's descent as
        // given: round the strut as `prepare_options` does, so that a line
        // the attachment fits measures exactly `line_height`.
        let half = (line_height - (strut_ascent + strut_descent + strut_leading)) / 2.0;
        let strut_up = (strut_ascent + half).round();
        let strut_down = line_height - strut_leading - strut_up;
        if align == nsh_core::VerticalAlign::Middle {
            let grow = (up - strut_up).max(down - strut_down).max(0.0);
            (top, strut_up + grow, strut_down + grow)
        } else {
            (top, up.max(strut_up), down.max(strut_down))
        }
    }

    /// Upper bound on the height of a line holding attachments when a fixed
    /// `lineHeight` is set (`0` when every attachment fits in `lineHeight`,
    /// keeping `MaximumLineHeight` at `lineHeight`). When an attachment
    /// grows past `lineHeight`, combine the widest extent above and below
    /// the baseline across attachments and spans so mixed alignments or
    /// larger text spans on that line are not clamped by `CTParagraphStyle`.
    fn tallest_attachment_line(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> CGFloat {
        let line_height = line_height(text);
        let shifted = text
            .spans
            .iter()
            .any(|s| s.start < s.end && s.style.baseline_shift != Points::ZERO);
        if line_height <= 0.0 || (text.attachments.is_empty() && !shifted) {
            return 0.0;
        }
        let (mut fit_up, mut fit_down, mut fit_lead) = (0.0_f64, 0.0_f64, 0.0_f64);
        for a in &text.attachments {
            let (_, up, down) = self.attachment_metrics(text, a, alignments);
            let style = text
                .span_at(a.index)
                .map_or_else(Default::default, |s| s.style);
            let f = self.fonts.get(&style);
            // SAFETY: a valid font.
            let (ascent, descent, leading) = unsafe { (f.ascent(), f.descent(), f.leading()) };
            fit_up = fit_up.max(up).max(ascent);
            fit_down = fit_down.max(down).max(descent);
            fit_lead = fit_lead.max(leading);
        }
        let (mut all_up, mut all_down, mut all_lead) = (fit_up, fit_down, fit_lead);
        for span in &text.spans {
            if span.start >= span.end {
                continue;
            }
            let f = self.fonts.get(&span.style);
            // SAFETY: a valid font.
            let (ascent, descent, leading) = unsafe { (f.ascent(), f.descent(), f.leading()) };
            // A shifted run (`kCTBaselineOffsetAttributeName`) counts as an
            // attachment does: its line holds it wherever it reaches.
            let shift = span.style.baseline_shift.0 as CGFloat;
            let (ascent, descent) = ((ascent + shift).max(0.0), (descent - shift).max(0.0));
            if shift != 0.0 || ascent + descent + leading <= line_height + 1e-4 {
                fit_up = fit_up.max(ascent);
                fit_down = fit_down.max(descent);
                fit_lead = fit_lead.max(leading);
            }
            all_up = all_up.max(ascent);
            all_down = all_down.max(descent);
            all_lead = all_lead.max(leading);
        }
        if fit_up + fit_down + fit_lead <= line_height + 1e-4 {
            0.0
        } else {
            all_up + all_down + all_lead
        }
    }

    #[cfg(test)]
    fn attributed_string(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        indent: Option<Points>,
    ) -> CFRetained<CFMutableAttributedString> {
        let tallest = self.tallest_attachment_line(text, alignments);
        self.attributed_string_with_tallest(text, alignments, indent, tallest)
    }

    fn attributed_string_with_tallest(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        indent: Option<Points>,
        tallest: CGFloat,
    ) -> CFRetained<CFMutableAttributedString> {
        let string =
            CFMutableAttributedString::new(None, 0).expect("CFAttributedStringCreateMutable");
        let s = Some(&*string);
        // CFString's UTF-8 decoder consumes a leading BOM, even when the
        // input is not an external representation. Keep it as a character:
        // the spans and attachments count it in their UTF-16 offsets.
        let content = if text.text.starts_with('\u{feff}') {
            let utf16: Vec<u16> = text.text.encode_utf16().collect();
            // SAFETY: a live buffer of exactly `utf16.len()` UTF-16 units;
            // CFStringCreateWithCharacters copies it.
            unsafe { CFString::with_characters(None, utf16.as_ptr(), utf16.len() as CFIndex) }
                .expect("CFStringCreateWithCharacters")
        } else {
            CFString::from_str(&text.text)
        };
        // SAFETY: valid mutable string and range.
        unsafe { CFMutableAttributedString::replace_string(s, WHOLE, Some(&content)) };
        let length = text.spans.last().map_or(0, |span| span.end as CFIndex);
        CFMutableAttributedString::begin_editing(s);
        let set = |range: CFRange, key: &CFString, value: &CFType| {
            // SAFETY: values have the types CoreText requires for their keys
            // (checked at each call), and every range lies within the string
            // because span offsets are UTF-16 units, like CFString.
            unsafe { CFMutableAttributedString::set_attribute(s, range, Some(key), Some(value)) }
        };
        let paragraph = paragraph_style(text, indent, tallest);
        // SAFETY: immutable CoreText constants (here and below).
        set(
            CFRange {
                location: 0,
                length,
            },
            unsafe { kCTParagraphStyleAttributeName },
            paragraph.as_ref(),
        );
        // Only where the language changes the glyphs or line breaking:
        // CoreText opens a line break iterator per line in tagged text
        // (`nsh_platform_apple::core_text::language_ranges`).
        if let Some(locale) = text.locale {
            let language = CFString::from_str(locale.as_str());
            for range in
                nsh_platform_apple::core_text::language_ranges(&text.text, locale.language())
            {
                let end = (range.end as CFIndex).min(length);
                let location = range.start as CFIndex;
                if location >= end {
                    break;
                }
                set(
                    CFRange {
                        location,
                        length: end - location,
                    },
                    unsafe { kCTLanguageAttributeName },
                    language.as_ref(),
                );
            }
        }
        for span in &text.spans {
            let range = CFRange {
                location: span.start as CFIndex,
                length: (span.end - span.start) as CFIndex,
            };
            let style = &span.style;
            set(
                range,
                unsafe { kCTFontAttributeName },
                self.fonts.get(style).as_ref(),
            );
            set(
                range,
                unsafe { kCTForegroundColorAttributeName },
                cg_color(style.color).as_ref(),
            );
            // A zero kern attribute disables CoreText's automatic kerning;
            // omitting it preserves the font's default. Nonzero spacing
            // retains the existing letterSpacing behavior.
            if style.letter_spacing != Points::ZERO
                || style.font_feature_settings.get(*b"kern") == Some(0)
            {
                let kern = CFNumber::new_cgfloat(style.letter_spacing.0 as CGFloat);
                set(range, unsafe { kCTKernAttributeName }, kern.as_ref());
            }
            // `verticalAlign` on a span: CoreText moves the run's glyph
            // positions up by it and grows its line to hold them.
            if style.baseline_shift != Points::ZERO {
                let shift = CFNumber::new_cgfloat(style.baseline_shift.0 as CGFloat);
                set(
                    range,
                    unsafe { kCTBaselineOffsetAttributeName },
                    shift.as_ref(),
                );
            }
            let decoration = cg_color(style.decoration_color.unwrap_or(style.color));
            let custom = style.decoration_style != nsh_core::DecorationStyle::Solid
                || style.decoration_thickness.is_some()
                || style.underline_offset.is_some();
            if custom && !style.decoration.is_none() {
                let code = match style.decoration_style {
                    nsh_core::DecorationStyle::Solid => 0,
                    nsh_core::DecorationStyle::Double => 1,
                    nsh_core::DecorationStyle::Dotted => 2,
                    nsh_core::DecorationStyle::Dashed => 3,
                    nsh_core::DecorationStyle::Wavy => 4,
                };
                let numbers = [
                    CFNumber::new_i32(code),
                    CFNumber::new_cgfloat(
                        style.decoration_thickness.unwrap_or(Points::ZERO).0 as CGFloat,
                    ),
                    CFNumber::new_cgfloat(
                        style
                            .underline_offset
                            .map_or(CGFloat::NAN, |o| o.0 as CGFloat),
                    ),
                ];
                let array = CFArray::from_retained_objects(&numbers);
                set(range, decoration_key(), array.as_ref());
            }
            // Every underline is drawn by `draw_decorations`, which breaks
            // it around the glyphs that cross it, as CoreText's own does.
            if style.decoration.underline {
                set(range, underline_key(), decoration.as_ref());
            }
            if style.decoration.line_through {
                set(range, strikethrough_key(), decoration.as_ref());
            }
            if let Some(b) = style.background {
                let node = CFNumber::new_i64(b.node as i64);
                set(range, background_key(), node.as_ref());
            }
        }
        // Attachments: their placeholders take the attachment's width and
        // its extent around the baseline (`verticalAlign`), and draw
        // nothing.
        let clear = cg_color(Color::TRANSPARENT);
        for a in &text.attachments {
            let range = CFRange {
                location: a.index as CFIndex,
                length: 1,
            };
            let (_, ascent, descent) = self.attachment_metrics(text, a, alignments);
            if let Some(delegate) = run_delegate(a.width.0 as CGFloat, ascent, descent) {
                set(
                    range,
                    unsafe { kCTRunDelegateAttributeName },
                    delegate.as_ref(),
                );
            }
            set(
                range,
                unsafe { kCTForegroundColorAttributeName },
                clear.as_ref(),
            );
        }
        CFMutableAttributedString::end_editing(s);
        // Italic text CoreText takes from fallback fonts without an italic
        // face (CJK in the system font) leans like the rest.
        for span in text.spans.iter().filter(|span| span.style.italic) {
            let range = CFRange {
                location: span.start as CFIndex,
                length: (span.end - span.start) as CFIndex,
            };
            slant_fallbacks(&string, range, &self.fonts.get(&span.style));
        }
        string
    }
}

/// A run delegate reserving `width`, `ascent` above the baseline and
/// `descent` below it.
fn run_delegate(
    width: CGFloat,
    ascent: CGFloat,
    descent: CGFloat,
) -> Option<CFRetained<CTRunDelegate>> {
    type Size = [CGFloat; 3];
    unsafe extern "C-unwind" fn dealloc(refcon: NonNull<c_void>) {
        // SAFETY: the box created below, freed once by CoreText.
        drop(unsafe { Box::from_raw(refcon.as_ptr().cast::<Size>()) });
    }
    unsafe extern "C-unwind" fn get_ascent(refcon: NonNull<c_void>) -> CGFloat {
        // SAFETY: the live box created below.
        unsafe { (*refcon.as_ptr().cast::<Size>())[1] }
    }
    unsafe extern "C-unwind" fn get_descent(refcon: NonNull<c_void>) -> CGFloat {
        // SAFETY: as above.
        unsafe { (*refcon.as_ptr().cast::<Size>())[2] }
    }
    unsafe extern "C-unwind" fn get_width(refcon: NonNull<c_void>) -> CGFloat {
        // SAFETY: as above.
        unsafe { (*refcon.as_ptr().cast::<Size>())[0] }
    }
    static CALLBACKS: CTRunDelegateCallbacks = CTRunDelegateCallbacks {
        version: kCTRunDelegateCurrentVersion as CFIndex,
        dealloc: Some(dealloc),
        getAscent: Some(get_ascent),
        getDescent: Some(get_descent),
        getWidth: Some(get_width),
    };
    let refcon = Box::into_raw(Box::new([width, ascent, descent]));
    // SAFETY: static callbacks; the delegate owns `refcon` (freed by
    // `dealloc`).
    let delegate = unsafe { CTRunDelegate::new(NonNull::from(&CALLBACKS), refcon.cast()) };
    if delegate.is_none() {
        // SAFETY: not handed over.
        drop(unsafe { Box::from_raw(refcon) });
    }
    delegate
}

/// The UTF-16 offset and length of every hard line break in `text` (a CRLF
/// is one), in order: the caret never goes after one.
/// Whether `c` is CJK punctuation: the CJK Symbols and Punctuation,
/// vertical and compatibility forms, and full- and half-width punctuation
/// blocks.
fn is_cjk_punctuation(c: char) -> bool {
    matches!(
        c,
        '\u{3000}'..='\u{303F}'
            | '\u{FE10}'..='\u{FE1F}'
            | '\u{FE30}'..='\u{FE4F}'
            | '\u{FF00}'..='\u{FF65}'
    )
}

fn hard_breaks(text: &str) -> Vec<(CFIndex, CFIndex)> {
    let mut breaks = Vec::new();
    let mut at: CFIndex = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let mut len = c.len_utf16() as CFIndex;
        if nsh_core::TextLineBreak::is_mandatory(c) {
            let mut width = len;
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
                width += 1;
                len += 1;
            }
            breaks.push((at, width));
        }
        at += len;
    }
    breaks
}

/// A box in content coordinates as the engine contract reports it.
fn bounds_of(rect: CGRect) -> nsh_core::Bounds<Points> {
    nsh_core::Bounds::new(
        Point::new(Points(rect.origin.x as f32), Points(rect.origin.y as f32)),
        Size::new(
            Points(rect.size.width as f32),
            Points(rect.size.height as f32),
        ),
    )
}

/// Where the lines put the placeholders at `attachments` (offset, top
/// above the baseline): the top left of each (y down in a box `height`
/// tall), if shown.
fn attachment_points(
    lines: &[LaidLine],
    attachments: &[(CFIndex, CGFloat)],
    height: CGFloat,
) -> Vec<Option<(f32, f32)>> {
    let mut points = vec![None; attachments.len()];
    for l in lines {
        // SAFETY: the line's own run array (of CTRuns).
        let runs = unsafe { l.line.glyph_runs() };
        for r in 0..runs.count() {
            // SAFETY: an index within the array.
            let run = unsafe { &*runs.value_at_index(r).cast::<CTRun>() };
            // SAFETY: a valid run.
            let range = unsafe { run.string_range() };
            // Only placeholder runs: an ellipsis token claims the range it
            // cut.
            // SAFETY: a valid run; an immutable CoreText key.
            let placeholder = unsafe {
                let key: *const CFString = kCTRunDelegateAttributeName;
                run.attributes().contains_ptr_key(key.cast())
            };
            if !placeholder {
                continue;
            }
            for (i, &(at, h)) in attachments.iter().enumerate() {
                if points[i].is_some() || at < range.location || at >= range.location + range.length
                {
                    continue;
                }
                // A delegate run holds its one placeholder glyph.
                let mut p = CGPoint::new(0.0, 0.0);
                // SAFETY: one position into a one-point buffer.
                unsafe {
                    run.positions(
                        CFRange {
                            location: 0,
                            length: 1,
                        },
                        NonNull::from(&mut p),
                    )
                };
                points[i] = Some(((l.origin.x + p.x) as f32, (height - l.origin.y - h) as f32));
            }
        }
    }
    points
}

/// The text's fixed `lineHeight`: its root paragraph strut's (0: none).
fn line_height(text: &AttributedText) -> CGFloat {
    text.paragraph_strut_or_first().line_height.0 as CGFloat
}

/// `tallest`: the height a line holding an attachment needs (see
/// `CoreTextEngine::tallest_attachment_line`); lines may grow up to it.
fn paragraph_style(
    text: &AttributedText,
    indent: Option<Points>,
    tallest: CGFloat,
) -> CFRetained<CTParagraphStyle> {
    let alignment = match text.align {
        // React Native: the right side in right-to-left layouts.
        TextAlign::Auto if text.rtl => CTTextAlignment::Right,
        TextAlign::Auto => CTTextAlignment::Natural,
        TextAlign::Left => CTTextAlignment::Left,
        TextAlign::Center => CTTextAlignment::Center,
        TextAlign::Right => CTTextAlignment::Right,
        TextAlign::Justify => CTTextAlignment::Justified,
    };
    let line_height = line_height(text);
    let setting = |spec, value: *const c_void, size| CTParagraphStyleSetting {
        spec,
        valueSize: size,
        value: NonNull::new(value.cast_mut()).expect("non-null setting"),
    };
    // `writingDirection`; natural (from the content) by default.
    let direction = match text.writing_direction {
        None => CTWritingDirection::Natural,
        Some(false) => CTWritingDirection::LeftToRight,
        Some(true) => CTWritingDirection::RightToLeft,
    };
    let mut settings = vec![
        setting(
            CTParagraphStyleSpecifier::Alignment,
            (&raw const alignment).cast(),
            size_of::<CTTextAlignment>(),
        ),
        setting(
            CTParagraphStyleSpecifier::BaseWritingDirection,
            (&raw const direction).cast(),
            size_of::<CTWritingDirection>(),
        ),
    ];
    // The first line of each paragraph starts `indent` in from the leading
    // edge (CSS's `text-indent`; `TextOptions` has dropped a value that is
    // not positive). CoreText starts a paragraph at each line break of the
    // text, so one setting covers the block.
    let indent = indent.map_or(0.0, |indent| indent.0 as CGFloat);
    if indent != 0.0 {
        settings.push(setting(
            CTParagraphStyleSpecifier::FirstLineHeadIndent,
            (&raw const indent).cast(),
            size_of::<CGFloat>(),
        ));
    }
    let max_line_height = line_height.max(tallest);
    if line_height > 0.0 {
        settings.push(setting(
            CTParagraphStyleSpecifier::MinimumLineHeight,
            (&raw const line_height).cast(),
            size_of::<CGFloat>(),
        ));
        settings.push(setting(
            CTParagraphStyleSpecifier::MaximumLineHeight,
            (&raw const max_line_height).cast(),
            size_of::<CGFloat>(),
        ));
    }
    // SAFETY: every setting points at a live value of the declared size.
    unsafe { CTParagraphStyle::new(settings.as_ptr(), settings.len()) }
}

impl Prepared {
    /// Typesets the text in a box `width` wide and [`MEASURE_HEIGHT`] tall,
    /// and the size `CTFramesetterSuggestFrameSizeWithConstraints` gives
    /// it, read from that frame's lines: its widest line without trailing
    /// white space (a paragraph's first line with its indent), and down to
    /// the last line's descent, rounded up to a whole point. `None` when
    /// the box does not hold all of the text.
    fn frame_size(&self, width: CGFloat) -> Option<(CFRetained<CTFrame>, CGSize)> {
        // CoreText suggests sizes in a box at most 1e7 wide: a line ending
        // in U+2028 measures as wide as that box.
        let rect = CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width.min(MEASURE_WIDTH), MEASURE_HEIGHT),
        );
        // SAFETY: a valid rectangle path and whole-string range; the
        // frame's own line array (of CTLines) and origins.
        unsafe {
            let path = CGPath::with_rect(rect, std::ptr::null());
            let frame = self.framesetter.frame(WHOLE, &path, None);
            if self.length > 0 && frame.visible_string_range().length < self.length {
                return None;
            }
            let lines = frame.lines();
            let count = lines.count();
            if count == 0 {
                return Some((frame, CGSize::new(0.0, 0.0)));
            }
            let last = count - 1;
            let mut widest: CGFloat = 0.0;
            let mut starts_paragraph = true;
            for i in 0..count {
                let line = &*lines.value_at_index(i).cast::<CTLine>();
                let width = line.typographic_bounds(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) - line.trailing_whitespace_width();
                let indent = if starts_paragraph { self.indent } else { 0.0 };
                widest = widest.max(width + indent);
                starts_paragraph = line_ends_paragraph(&self.string, line.string_range());
            }
            let line = &*lines.value_at_index(last).cast::<CTLine>();
            let mut descent = 0.0;
            line.typographic_bounds(std::ptr::null_mut(), &mut descent, std::ptr::null_mut());
            let mut origin = CGPoint::new(0.0, 0.0);
            frame.line_origins(
                CFRange {
                    location: last,
                    length: 1,
                },
                NonNull::from(&mut origin),
            );
            let height = (MEASURE_HEIGHT - origin.y + descent).ceil();
            let widest = self.breaking_width(&lines, widest, width.min(MEASURE_WIDTH));
            Some((frame, CGSize::new(widest, height)))
        }
    }

    /// The narrowest box, from `widest` up to `width` (the box `lines` were
    /// typeset in), that CoreText breaks into the same lines. It can decide
    /// a break on more than the width the line then takes (a line of Han
    /// with a `，` after Latin letters by an eighth of an em, #6694):
    /// typeset as wide as its widest line, such a line wraps its last
    /// character, and the text takes a line more than it measured. Only a
    /// text with CJK punctuation is checked ([`Prepared::compresses_punctuation`]):
    /// breaking every line again costs as much as typesetting it.
    ///
    /// # Safety
    ///
    /// `lines` is the line array (of `CTLine`s) of a frame of this text.
    unsafe fn breaking_width(&self, lines: &CFArray, widest: CGFloat, width: CGFloat) -> CGFloat {
        if !self.compresses_punctuation || width <= widest {
            return widest;
        }
        let typesetter = self.typesetter();
        // As the frame breaks a paragraph's first line: its indent off the
        // width, its tab stops from the indent.
        // SAFETY: a line's start in this text.
        let breaks_at = |range: CFRange, indent: CGFloat, at: CGFloat| unsafe {
            typesetter.suggest_line_break_with_offset(range.location, at - indent, indent)
                >= range.length
        };
        let mut starts_paragraph = true;
        // SAFETY: the frame's own lines.
        let wrapping: Vec<(CFRange, CGFloat)> = (0..lines.count())
            .filter_map(|i| {
                let range = unsafe { (*lines.value_at_index(i).cast::<CTLine>()).string_range() };
                let indent = if starts_paragraph { self.indent } else { 0.0 };
                starts_paragraph = line_ends_paragraph(&self.string, range);
                (!breaks_at(range, indent, widest)).then_some((range, indent))
            })
            .collect();
        if wrapping.is_empty() {
            return widest;
        }
        // The least 64th of a point they break the same at, so that every
        // box it fits in measures it the same (the core shares one measure
        // between them, `breaks_lines_greedily`); a 64th is exact in `f32`.
        let (mut narrower, mut wider) = ((widest * 64.0).floor(), (width * 64.0).ceil());
        while wider - narrower > 1.0 {
            let mid = ((narrower + wider) / 2.0).floor();
            if wrapping
                .iter()
                .all(|&(range, indent)| breaks_at(range, indent, mid / 64.0))
            {
                wider = mid;
            } else {
                narrower = mid;
            }
        }
        (wider / 64.0).min(width)
    }

    fn typesetter(&self) -> CFRetained<CTTypesetter> {
        // SAFETY: a valid framesetter.
        unsafe { self.framesetter.typesetter() }
    }

    /// Length (UTF-16 units) of the first `lines` lines at `width`.
    fn lines_length(&self, lines: u32, width: f64) -> CFIndex {
        self.last_line(lines, width).end
    }

    /// The characters of the last of the first `lines` lines at `width`.
    fn last_line(&self, lines: u32, width: f64) -> Range<CFIndex> {
        let typesetter = self.typesetter();
        let (mut start, mut end) = (0, 0);
        for _ in 0..lines {
            if end >= self.length {
                break;
            }
            // SAFETY: `end` lies within the string.
            let count = unsafe { typesetter.suggest_line_break(end, width) };
            if count <= 0 {
                break;
            }
            start = end;
            end += count;
        }
        start..end
    }

    /// Truncation mode, or `None` for a line cut at the box's edge.
    fn truncation_type(&self) -> Option<CTLineTruncationType> {
        match self.ellipsize {
            EllipsizeMode::Tail => Some(CTLineTruncationType::End),
            EllipsizeMode::Head => Some(CTLineTruncationType::Start),
            EllipsizeMode::Middle => Some(CTLineTruncationType::Middle),
            EllipsizeMode::Clip => None,
        }
    }

    /// The token copies the attributes of the last character that is not
    /// an attachment (a placeholder's would make it invisible).
    fn ellipsis_attr_index(&self, start: CFIndex) -> (CFIndex, bool) {
        let mut last = (self.length - 1).max(start);
        loop {
            let is_attachment = self.attachments.iter().any(|&(at, _)| at == last);
            if !is_attachment || last == start {
                return (last, is_attachment);
            }
            last -= 1;
        }
    }

    /// How much taller (above and below its baseline) the last line gets
    /// when the text left over after `line` is truncated `width` wide
    /// ([`truncated_line_growth`]). A clipped line holds the rest of the
    /// text past the box's edge, not shown, and keeps its line's height.
    fn truncation_growth(
        &self,
        line: Range<CFIndex>,
        width: f64,
        cache: Option<&mut Option<Box<TruncationGrowthCache>>>,
    ) -> (CGFloat, CGFloat) {
        let Some(kind) = self.truncation_type() else {
            return (0.0, 0.0);
        };
        if line.end >= self.length || line.is_empty() {
            return (0.0, 0.0);
        }
        // SAFETY: ranges within the string; the lines typeset from it.
        unsafe {
            let typesetter = self.typesetter();
            let set = typesetter.line(CFRange {
                location: line.start,
                length: line.end - line.start,
            });
            let rest = typesetter.line(CFRange {
                location: line.start,
                length: self.length - line.start,
            });
            // The ellipsis can be taller than the font CoreText fell back
            // to for the source characters. Skip truncating only if both
            // the rest of the text and the token fit the set line.
            let (index, attachment) = self.ellipsis_attr_index(line.start);
            let token = if reaches_past(&rest, &set) {
                ellipsis_token(&self.string, index)
            } else {
                let Some(token) = ellipsis_reaching_past(&self.string, index, attachment, &set)
                else {
                    return (0.0, 0.0);
                };
                token
            };
            let shown = if self.ellipsize == EllipsizeMode::Tail
                && segment_content_end(&self.string, line.start) < self.length
            {
                // Same `Tail` line as `truncate` on a hard-break segment;
                // skip CoreText's width-only cut when `rest` already ellipsized.
                clamped_last_line(
                    &self.string,
                    &typesetter,
                    line.start,
                    self.ellipsize,
                    index,
                    width,
                )
            } else {
                rest.truncated_line(width, kind, Some(&token))
            };
            let Some(shown) = shown else {
                return (0.0, 0.0);
            };
            truncated_line_growth(&self.framesetter, &self.string, &set, &shown, cache)
        }
    }

    /// The last shown line `range` cut to `width` as `textOverflow` says,
    /// standing for the text after it ([`clamped_last_line`]): text without a
    /// hard break after `start` takes the original path; a cut line stops at a
    /// hard break before the next paragraph instead of joining it.
    fn truncate(&self, range: CFRange, width: f64) -> Option<CFRetained<CTLine>> {
        let (index, _) = self.ellipsis_attr_index(range.location);
        clamped_last_line(
            &self.string,
            &self.typesetter(),
            range.location,
            self.ellipsize,
            index,
            width,
        )
    }
}

/// Whether `line` has a run whose own box already reaches past the root
/// strut: an attachment delegate, or a larger font the fixed line height
/// holds as it always has.
fn reaches_past_strut(line: &CTLine, strut_size: CGFloat) -> bool {
    // SAFETY: the line's own runs and their attribute dictionaries.
    unsafe {
        let runs = line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<objc2_core_text::CTRun>();
            let key: *const CFString = kCTRunDelegateAttributeName;
            if run.attributes().contains_ptr_key(key.cast()) {
                return true;
            }
            let attributes = run.attributes();
            let attributes: &objc2_core_foundation::CFDictionary<CFString, CFType> =
                attributes.cast_unchecked();
            if let Some(font) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
                && font.size() > strut_size + 0.01
            {
                return true;
            }
        }
    }
    false
}

/// The prepared text with an optional first-line indent.
fn prepare_options(
    engine: &CoreTextEngine,
    text: &AttributedText,
    alignments: &nsh_core::AttachmentAlignments,
    indent: Option<Points>,
) -> Prepared {
    let lh = line_height(text);
    let tallest = engine.tallest_attachment_line(text, alignments);
    let max_line_height = lh.max(tallest);
    let string = engine.attributed_string_with_tallest(text, alignments, indent, tallest);
    let attributed: &CFAttributedString = &string;
    // SAFETY: a valid attributed string.
    let framesetter = unsafe { CTFramesetter::with_attributed_string(attributed) };
    let strut_style = text.paragraph_strut_or_first();
    let attachments: Vec<_> = text
        .attachments
        .iter()
        .map(|a| {
            (
                a.index as CFIndex,
                engine.attachment_metrics(text, a, alignments).0,
            )
        })
        .collect();
    let (strut_up, strut_shift, may_undermeasure_last_line) = if lh > 0.0 {
        let strut_font = engine.fonts.get(&strut_style);
        // SAFETY: a valid font.
        let (ascent, descent, leading) = unsafe {
            (
                strut_font.ascent(),
                strut_font.descent(),
                strut_font.leading(),
            )
        };
        // The font's line gap is no part of the fixed height: CoreText adds
        // it below the line. Only the room an attachment gets
        // (`attachment_metrics`) counts it.
        let gap = if text.attachments.is_empty() {
            0.0
        } else {
            leading
        };
        // CoreText reports fixed-height line ascents in whole
        // points; quantize the strut the same way so a line of only
        // smaller spans lands exactly on a root-font line's baseline.
        let up = (ascent + (lh - (ascent + descent + gap)) / 2.0).round();
        // An attachment or a raised run that needs the room the lines would
        // move into keeps them all where CoreText puts them, as does an
        // attachment beside a line gap.
        let moved = strut_baseline(ascent, descent, lh, engine.scale.get());
        let fits = gap == 0.0
            && max_line_height <= lh + 1e-4
            && text
                .attachments
                .iter()
                .zip(&attachments)
                .all(|(a, &(_, top))| {
                    top <= moved + 0.01 && a.height.0 as CGFloat - top <= lh - moved + 0.01
                });
        let shift = if fits { moved - up } else { 0.0 };
        let near = !text.text.is_empty()
            && (is_near_natural_line_height(&strut_font, lh)
                || text
                    .spans
                    .iter()
                    .any(|span| is_near_natural_line_height(&engine.fonts.get(&span.style), lh)));
        (Some(up), shift, near)
    } else {
        (None, 0.0, false)
    };
    Prepared {
        framesetter,
        typesetting: RefCell::default(),
        length: text.text.encode_utf16().count() as CFIndex,
        string,
        max_lines: text.max_lines,
        ellipsize: text.ellipsize,
        align: text.align,
        rtl: text.rtl,
        writing_direction: text.writing_direction,
        text: Arc::from(text.text.as_str()),
        line_height: lh,
        max_line_height,
        may_undermeasure_last_line,
        compresses_punctuation: text.text.chars().any(is_cjk_punctuation),
        strut_size: strut_style.font_size.0 as CGFloat,
        strut_up,
        strut_shift,
        attachments,
        breaks: hard_breaks(&text.text),
        indent: indent.map_or(0.0, |indent| indent.0 as CGFloat),
        flush_left: matches!(text.align, TextAlign::Auto | TextAlign::Left)
            && !text.rtl
            && text.writing_direction != Some(true)
            && !text.text.chars().any(starts_rtl),
        uniform_style: text.spans.len() <= 1
            && !text.spans.iter().any(|s| s.style.italic)
            && text.attachments.is_empty(),
    }
}

impl TextEngine for CoreTextEngine {
    type Prepared = Prepared;

    fn prepare(&self, text: &AttributedText) -> Prepared {
        prepare_options(self, text, &nsh_core::AttachmentAlignments::default(), None)
    }

    fn prepare_aligned(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> Prepared {
        prepare_options(self, text, alignments, None)
    }

    fn prepare_with(
        &self,
        text: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        options: &nsh_core::TextOptions,
    ) -> Prepared {
        prepare_options(self, text, alignments, options.indent)
    }

    fn measure(&self, prepared: &Prepared, max_width: Option<Points>) -> Size<Points> {
        let width = max_width.map_or(CGFloat::MAX, |w| w.0 as CGFloat);
        let last = (prepared.max_lines > 0).then(|| prepared.last_line(prepared.max_lines, width));
        // Lines cut by `numberOfLines` are measured by CoreText alone (a
        // frame of them sets its last line apart from the rest), and laying
        // them out typesets all of the text again.
        let cut = last.as_ref().filter(|last| last.end < prepared.length);
        let range = cut.map_or(WHOLE, |last| CFRange {
            location: 0,
            length: last.end,
        });
        let measured = cut.is_none().then(|| prepared.frame_size(width)).flatten();
        let mut typesetting = prepared.typesetting.borrow_mut();
        let mut size = match measured {
            Some((frame, mut size)) => {
                if prepared.may_undermeasure_last_line && size.height > 0.0 {
                    // SAFETY: `frame` is a live `CTFrame` laid out at `MEASURE_HEIGHT`.
                    size.height += unsafe {
                        measure_last_line_deficit(
                            &prepared.framesetter,
                            Some((&frame, MEASURE_HEIGHT)),
                            range,
                            width,
                            size,
                            prepared.line_height,
                            prepared.max_line_height,
                        )
                    };
                }
                // The width the frame was typeset at (`frame_size` caps it).
                typesetting.measured = Some(Measured {
                    frame,
                    width: width.min(MEASURE_WIDTH),
                    size,
                });
                size
            }
            None => {
                typesetting.measured = None;
                // SAFETY: a range within the string, no frame attributes,
                // no fit range out-param.
                let mut size = unsafe {
                    prepared.framesetter.suggest_frame_size_with_constraints(
                        range,
                        None,
                        CGSize::new(width, CGFloat::MAX),
                        std::ptr::null_mut(),
                    )
                };
                if prepared.may_undermeasure_last_line && size.height > 0.0 {
                    // SAFETY: `range` lies within `prepared.string`.
                    size.height += unsafe {
                        measure_last_line_deficit(
                            &prepared.framesetter,
                            None,
                            range,
                            width,
                            size,
                            prepared.line_height,
                            prepared.max_line_height,
                        )
                    };
                }
                size
            }
        };
        // A last line cut before another paragraph draws that line plus `…`:
        // the box must fit that ellipsized line's width AND the wider lines
        // above it, not just the un-ellipsized prefix's width. Only this
        // hard-break branch typesets one more CTLine; ordinary text keeps
        // the single pass above.
        if let (Some(last), Some(_)) = (&last, &cut)
            && cuts_before_paragraph(&prepared.string, last.start, prepared.ellipsize)
            && let Some(line) = prepared.truncate(
                CFRange {
                    location: last.start,
                    length: last.end - last.start,
                },
                width,
            )
        {
            size.width = size
                .width
                .max(trimmed_line_width(&line) + 1e-4)
                .min(width.max(0.0));
        }
        let size = Size::new(Points(size.width as f32), Points(size.height as f32));
        // The last line as the box this returns lays it out: truncated as
        // wide as the box.
        let (up, down) = last.map_or((0.0, 0.0), |last| {
            let cache = prepared.uniform_style.then_some(&mut typesetting.growth);
            prepared.truncation_growth(last, size.width.0 as CGFloat, cache)
        });
        Size::new(size.width, Points(size.height.0 + (up + down) as f32))
    }

    fn first_baseline(&self, prepared: &Prepared, width: Points) -> Option<Points> {
        // Typeset at the size it measures `width` wide, as the text is laid
        // out: its first line's origin is its baseline, from the box's
        // bottom.
        let layout = self.layout(prepared, self.measure(prepared, Some(width)));
        let layout = layout.downcast::<CoreTextLayout>()?;
        let first = layout.lines.first()?;
        Some(Points((layout.height - first.origin.y) as f32))
    }

    fn layout(&self, prepared: &Prepared, size: Size<Points>) -> TextLayout {
        let (width, height) = (size.width.0 as CGFloat, size.height.0 as CGFloat);
        // The frame the text measured this box with: its lines are the same,
        // a constant way further from the bottom of its taller box.
        let measured = {
            let mut typesetting = prepared.typesetting.borrow_mut();
            let measured = typesetting
                .measured
                .as_ref()
                .filter(|m| m.fits(width, height, prepared.flush_left))
                .map(|m| m.frame.clone());
            // A frame this box cannot take is not kept: a text laid out
            // holds its own lines (the taken frame's, shared with it).
            if measured.is_none() {
                typesetting.measured = None;
            }
            measured
        };
        let reused = measured.is_some();
        let mut frame_height = if reused { MEASURE_HEIGHT } else { height };
        let mut frame: CFRetained<CTFrame> = measured.unwrap_or_else(|| {
            let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height));
            // SAFETY: a valid rectangle path and whole-string range.
            unsafe {
                let path = CGPath::with_rect(rect, std::ptr::null());
                prepared.framesetter.frame(WHOLE, &path, None)
            }
        });
        // CoreText drops the first line when its scaled metrics exceed an
        // explicit box height. Keep that line at its normal top position;
        // the view's bounds still control drawing and clipping. A measured
        // frame is as tall as any text: it dropped nothing.
        // SAFETY: valid framesetter, frame and a range within the string.
        unsafe {
            if !reused
                && width > 0.0
                && height > 0.0
                && prepared.length > 0
                && frame.lines().count() == 0
            {
                let range = CFRange {
                    location: 0,
                    length: prepared.lines_length(1, width),
                };
                let first = prepared.framesetter.suggest_frame_size_with_constraints(
                    range,
                    None,
                    CGSize::new(width, CGFloat::MAX),
                    std::ptr::null_mut(),
                );
                frame_height = height.max(first.height.ceil());
                let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, frame_height));
                let path = CGPath::with_rect(rect, std::ptr::null());
                frame = prepared.framesetter.frame(range, &path, None);
            }
        }
        // SAFETY: the frame's own line array (of CTLines) and origins.
        let mut lines = unsafe {
            let array = frame.lines();
            let count = array.count();
            let mut origins = vec![CGPoint::new(0.0, 0.0); count as usize];
            if let Some(ptr) = NonNull::new(origins.as_mut_ptr()) {
                frame.line_origins(WHOLE, ptr);
            }
            if frame_height != height {
                for origin in &mut origins {
                    origin.y -= frame_height - height;
                }
            }
            (0..count)
                .map(|i| {
                    let line = array.value_at_index(i).cast::<CTLine>();
                    let line = CFRetained::retain(NonNull::new(line.cast_mut()).expect("line"));
                    let range = line.string_range();
                    // The caret stays before the hard break ending the line.
                    let end = range.location + range.length;
                    let caret_end = prepared
                        .breaks
                        .binary_search_by_key(&end, |&(at, len)| at + len)
                        .ok()
                        .and_then(|b| prepared.breaks.get(b))
                        .map_or(end, |&(at, _)| at.max(range.location));
                    LaidLine {
                        line,
                        origin: origins[i as usize],
                        strut_ascent: None,
                        range,
                        caret_end,
                        truncated: false,
                    }
                })
                .collect::<Vec<_>>()
        };
        if prepared.max_lines > 0 {
            lines.truncate(prepared.max_lines as usize);
        }
        // The metrics CoreText placed the last line by, and how far its ellipsis
        // moved it down: the cut line that takes its place has its fonts' own.
        let mut placed_by = None;
        // Text left over (cut by `numberOfLines` or the box): ellipsize the
        // last line.
        if let Some(last) = lines.last_mut() {
            // SAFETY: a valid line.
            let range = unsafe { last.line.string_range() };
            if range.location + range.length < prepared.length
                && let Some(truncated) = prepared.truncate(range, width)
            {
                let paragraph_rtl = paragraph_is_rtl(
                    prepared.writing_direction,
                    &prepared.text,
                    range.location.max(0) as usize,
                );
                // SAFETY: a valid line.
                last.origin.x = unsafe {
                    truncated_line_x(
                        &truncated,
                        prepared.align,
                        prepared.rtl,
                        paragraph_rtl,
                        width,
                    )
                };
                let mut moved = 0.0;
                // As `measure` grew the box for it: below the line above.
                if prepared.ellipsize != EllipsizeMode::Clip {
                    let mut typesetting = prepared.typesetting.borrow_mut();
                    let cache = prepared.uniform_style.then_some(&mut typesetting.growth);
                    // SAFETY: lines typeset from the prepared string.
                    let (up, _) = unsafe {
                        truncated_line_growth(
                            &prepared.framesetter,
                            &prepared.string,
                            &last.line,
                            &truncated,
                            cache,
                        )
                    };
                    last.origin.y -= up;
                    moved = up;
                }
                placed_by = Some((line_metrics(&last.line), moved));
                last.line = truncated;
                last.caret_end = prepared.length;
                last.truncated = true;
            }
        }
        // A line made only of smaller inline spans still contains the root
        // strut. CoreText centers the line's own extent in the fixed height,
        // so move such a line down to the strut's baseline; a taller span or
        // attachment already reaches at least that far and is left as laid out.
        if let Some(strut_up) = prepared.strut_up {
            let count = lines.len();
            // Line `i`'s metrics as CoreText placed it, its move since, and
            // the metrics it has now.
            let placed = |i: usize, line: &LaidLine| {
                let now = line_metrics(&line.line);
                match placed_by {
                    Some((by, moved)) if i + 1 == count => (by, moved, now),
                    _ => (now, 0.0, now),
                }
            };
            let align_line = |line: &mut LaidLine, (metrics, moved, now), line_top| {
                let (ascent, descent, leading) = now;
                let unexpanded = ascent + descent + leading < prepared.line_height - 0.01;
                let (ascent, descent, leading) = metrics;
                let placed_ascent = moved
                    + placed_line_ascent(
                        ascent,
                        descent,
                        leading,
                        line_top,
                        line.origin.y + moved,
                        prepared.line_height,
                    );
                if placed_ascent < strut_up && !reaches_past_strut(&line.line, prepared.strut_size)
                {
                    line.origin.y -= strut_up - placed_ascent;
                    line.strut_ascent = Some(strut_up);
                } else if unexpanded {
                    // CoreText took its natural-line-height fast path and left
                    // `typographic_bounds` unexpanded (as a cut line's are);
                    // record the placed ascent so that the boxes of `lines()`
                    // still have the full height.
                    line.strut_ascent = Some(placed_ascent);
                }
                // Every line then moves from CoreText's whole point to the
                // device pixel, by as much, so that they stay level with each
                // other. Its box stays where it is.
                if prepared.strut_shift != 0.0 {
                    line.origin.y -= prepared.strut_shift;
                    let up = line.strut_ascent.unwrap_or(now.0);
                    line.strut_ascent = Some(up + prepared.strut_shift);
                }
            };
            if prepared.max_line_height <= prepared.line_height + 1e-4 {
                for (i, line) in lines.iter_mut().enumerate() {
                    let line_top = height - i as CGFloat * prepared.line_height;
                    align_line(line, placed(i, line), line_top);
                }
            } else {
                let placed: Vec<_> = lines
                    .iter()
                    .enumerate()
                    .map(|(i, l)| placed(i, l))
                    .collect();
                let origins_y: Vec<CGFloat> = lines
                    .iter()
                    .zip(&placed)
                    .map(|(l, (_, moved, _))| l.origin.y + moved)
                    .collect();
                let bounds: Vec<_> = placed.iter().map(|&(metrics, ..)| metrics).collect();
                let line_tops = fixed_line_tops(
                    height,
                    prepared.line_height,
                    prepared.max_line_height,
                    &origins_y,
                    &bounds,
                );
                for ((line, &by), line_top) in lines.iter_mut().zip(&placed).zip(line_tops) {
                    align_line(line, by, line_top);
                }
            }
        }
        let attachments = if prepared.attachments.is_empty() {
            Vec::new()
        } else {
            attachment_points(&lines, &prepared.attachments, height)
        };
        let strikethrough = has_strikethrough(prepared);
        // How far down from the box's top its underlines reach.
        let underline_bottom = if strikethrough {
            lines.iter().fold(0.0, |most: CGFloat, line| {
                let reach = nsh_platform_apple::core_text::line_underline_reach(&line.line);
                if reach > 0.0 {
                    most.max(height - line.origin.y + reach)
                } else {
                    most
                }
            })
        } else {
            0.0
        };
        TextLayout(std::sync::Arc::new(CoreTextLayout {
            strikethrough,
            underline_bottom,
            lines,
            height,
            line_height: prepared.line_height,
            attachments,
        }))
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<Point<Points>>> {
        layout
            .downcast::<CoreTextLayout>()
            .map_or_else(Vec::new, |l| {
                l.attachments
                    .iter()
                    .map(|a| a.map(|(x, y)| Point::new(Points(x), Points(y))))
                    .collect()
            })
    }

    fn lines(&self, layout: &TextLayout) -> Vec<nsh_core::TextLine> {
        let Some(layout) = layout.downcast::<CoreTextLayout>() else {
            return Vec::new();
        };
        layout
            .lines
            .iter()
            .map(|l| {
                let (mut ascent, mut descent, mut leading) = (0.0, 0.0, 0.0);
                // SAFETY: a valid line and out pointers.
                let width = unsafe {
                    l.line
                        .typographic_bounds(&mut ascent, &mut descent, &mut leading)
                };
                if let Some(strut) = l.strut_ascent {
                    let total = (ascent + descent + leading).max(layout.line_height);
                    ascent = strut;
                    descent = (total - leading - strut).max(0.0);
                }
                let (cap, x_height) =
                    line_font(&l.line).map_or((ascent * 0.7, ascent * 0.5), |f| {
                        // SAFETY: a valid font.
                        unsafe { (f.cap_height(), f.x_height()) }
                    });
                nsh_core::TextLine {
                    text: String::new(),
                    start: l.range.location as u32,
                    end: (l.range.location + l.range.length) as u32,
                    x: Points(l.origin.x as f32),
                    y: Points((layout.height - l.origin.y - ascent) as f32),
                    width: Points(width as f32),
                    height: Points((ascent + descent + leading) as f32),
                    ascender: Points(ascent as f32),
                    descender: Points(descent as f32),
                    cap_height: Points(cap as f32),
                    x_height: Points(x_height as f32),
                }
            })
            .collect()
    }

    fn hit_test(&self, layout: &TextLayout, point: Point<Points>) -> TextPosition {
        layout
            .downcast::<CoreTextLayout>()
            .map_or_else(TextPosition::default, |l| {
                l.position_at(CGPoint::new(point.x.0 as CGFloat, point.y.0 as CGFloat))
            })
    }

    fn caret_rect(
        &self,
        layout: &TextLayout,
        position: TextPosition,
    ) -> Option<nsh_core::Bounds<Points>> {
        layout
            .downcast::<CoreTextLayout>()?
            .caret_box(position)
            .map(bounds_of)
    }

    fn range_rects(
        &self,
        layout: &TextLayout,
        range: std::ops::Range<u32>,
        out: &mut Vec<nsh_core::Bounds<Points>>,
    ) {
        let Some(layout) = layout.downcast::<CoreTextLayout>() else {
            return;
        };
        out.extend(
            layout
                .range_boxes(range.start as usize, range.end as usize)
                .into_iter()
                .map(|(rect, ..)| bounds_of(rect)),
        );
    }

    fn register_font(&self, data: &[u8]) -> Result<(), String> {
        // CoreText registers fonts synchronously only from files: write the
        // data to a content-addressed file first.
        let path = font_file(data).map_err(|e| format!("cannot store font: {e}"))?;
        let url = CFURL::from_file_path(&path).ok_or("bad font path")?;
        let mut error = std::ptr::null_mut();
        // SAFETY: a valid file URL and error out-param.
        let ok = unsafe {
            CTFontManagerRegisterFontsForURL(&url, CTFontManagerScope::Process, &mut error)
        };
        // Fonts resolve differently now (a family may have been missing).
        self.fonts.clear();
        if ok {
            return Ok(());
        }
        // SAFETY: on failure the out-param holds a +1 CFError.
        let error = unsafe { CFRetained::from_raw(NonNull::new(error).ok_or("unknown error")?) };
        // kCTFontManagerErrorAlreadyRegistered: e.g. after a hot reload.
        if error.code() == 105 {
            return Ok(());
        }
        Err(error
            .description()
            .map_or_else(|| "font rejected".to_owned(), |d| d.to_string()))
    }
}

/// Writes font data to `<temp>/nsh-fonts/<hash>.font` (once).
fn font_file(data: &[u8]) -> std::io::Result<std::path::PathBuf> {
    use std::{
        hash::{Hash, Hasher},
        sync::atomic::{AtomicU64, Ordering},
    };
    let mut hasher = std::hash::DefaultHasher::new();
    data.hash(&mut hasher);
    let dir = std::env::temp_dir().join("nsh-fonts");
    let path = dir.join(format!("{:016x}.font", hasher.finish()));
    if !path.exists() {
        static WRITES: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&dir)?;
        // A file of this write's own: another process may store the same font
        // at this moment, and would move away a name both write.
        let n = WRITES.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}-{n}.tmp", std::process::id()));
        std::fs::write(&tmp, data)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })?;
    }
    Ok(path)
}

fn has_strikethrough(prepared: &Prepared) -> bool {
    let mut index = 0;
    let source: &CFAttributedString = &prepared.string;
    while index < prepared.length {
        let mut range = CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: `index` lies within the string; `range` is a valid out-param.
        let value = unsafe {
            CFAttributedString::attribute(source, index, Some(strikethrough_key()), &mut range)
        };
        if value.is_some() {
            return true;
        }
        let mut other = CFRange {
            location: 0,
            length: 0,
        };
        // SAFETY: as above.
        let underline = unsafe {
            CFAttributedString::attribute(source, index, Some(underline_key()), &mut other)
        };
        if underline.is_some() {
            return true;
        }
        if other.location + other.length < range.location + range.length {
            range = other;
        }
        index = (range.location + range.length).max(index + 1);
    }
    false
}

/// Warms up font and CoreText caches (process-wide) on a background thread
/// so the first real layout does not pay for them.
pub(crate) fn prewarm() {
    let engine = CoreTextEngine::default();
    for (size, weight) in [(14.0, 400), (17.0, 400), (17.0, 700)] {
        let mut text = AttributedText::default();
        let style = ResolvedTextStyle {
            font_size: Points(size),
            font_weight: weight,
            ..Default::default()
        };
        text.push("Hg 0123 ab", style);
        let prepared = engine.prepare(&text);
        let measured = engine.measure(&prepared, Some(Points(100.0)));
        let _ = engine.layout(&prepared, measured);
    }
}

/// Fills the span backgrounds of `layout` (view coordinates, y down),
/// behind the glyphs: per line, its runs (CoreText
/// splits them where a background starts or ends) joined by
/// [`nsh_core::BackgroundBox::join`], as tall as their fonts.
pub(crate) fn draw_backgrounds(
    cx: &objc2_core_graphics::CGContext,
    text: &AttributedText,
    layout: &CoreTextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
) {
    let c = Some(cx);
    let bottom = (content.origin.y.0 + content.size.height.0) as CGFloat;
    let mut pieces = Vec::new();
    for line in &layout.lines {
        pieces.clear();
        // SAFETY: the line's own run array (of CTRuns), valid out pointers
        // and a one-glyph range inside each non-empty run.
        let (width, trailing) = unsafe {
            let runs = line.line.glyph_runs();
            for i in 0..runs.count() {
                let run = &*runs.value_at_index(i).cast::<CTRun>();
                if run.glyph_count() == 0 {
                    continue;
                }
                let mut first = CGPoint::new(0.0, 0.0);
                run.positions(
                    CFRange {
                        location: 0,
                        length: 1,
                    },
                    NonNull::from(&mut first),
                );
                let (mut ascent, mut descent) = (0.0, 0.0);
                let width =
                    run.typographic_bounds(WHOLE, &mut ascent, &mut descent, std::ptr::null_mut());
                let index = run.string_range().location.max(0) as u32;
                // An attachment's placeholder is as tall as it: the text
                // around it sets the box.
                if text.attachments.iter().any(|a| a.index == index) {
                    (ascent, descent) = (0.0, 0.0);
                } else {
                    // A shifted run's glyphs (`kCTBaselineOffsetAttributeName`)
                    // stand above the baseline by their position: its box
                    // goes with them.
                    (ascent, descent) = (ascent + first.y, descent - first.y);
                }
                pieces.push(nsh_core::LinePiece {
                    x: Points((line.origin.x + first.x) as f32),
                    width: Points(width as f32),
                    background: text.background_at(index),
                    ascent: Points(ascent as f32),
                    descent: Points(descent as f32),
                });
            }
            (
                line.line.typographic_bounds(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                line.line.trailing_whitespace_width(),
            )
        };
        pieces.sort_by(|a, b| a.x.0.total_cmp(&b.x.0));
        // Whitespace hanging past the line's end: on its left right to left.
        let x = line.origin.x as f32;
        let (left, right) = if text.rtl {
            (x + trailing as f32, x + width as f32)
        } else {
            (x, x + (width - trailing) as f32)
        };
        let baseline = bottom - line.origin.y;
        nsh_core::BackgroundBox::join(pieces.iter().copied(), (Points(left), Points(right)), |b| {
            let rect = CGRect::new(
                CGPoint::new(
                    content.origin.x.0 as CGFloat + b.x.0 as CGFloat,
                    baseline - b.ascent.0 as CGFloat,
                ),
                CGSize::new(b.width.0 as CGFloat, (b.ascent + b.descent).0 as CGFloat),
            );
            let path = crate::decor::rounded(rect, nsh_core::CornerRadii::all(b.radius()));
            objc2_core_graphics::CGContext::set_fill_color_with_color(
                c,
                Some(&cg_color(b.background.color)),
            );
            objc2_core_graphics::CGContext::add_path(c, Some(&path));
            objc2_core_graphics::CGContext::fill_path(c);
        });
    }
}

#[cfg(test)]
mod hit_regressions {
    use super::*;

    /// Adwaita Sans (OFL), subset to H with the wght and opsz axes.
    #[test]
    fn font_variations_change_measured_width_and_cache_key() {
        let engine = CoreTextEngine::default();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../nsh-platform-web/tests/fonts/AdwaitaSans-Var-Subset.ttf");
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        engine.register_font(&bytes).unwrap();
        let width = |axes, font_weight| {
            let mut text = AttributedText::default();
            text.push(
                "HHHHHHHH",
                ResolvedTextStyle {
                    font_family: Some(nsh_core::FontFamily::new("Adwaita Sans")),
                    font_size: Points(40.0),
                    font_weight,
                    font_variation_settings: nsh_core::FontVariationSettings::parse(axes).unwrap(),
                    ..Default::default()
                },
            );
            engine.measure(&engine.prepare(&text), None).width.0
        };
        let normal = width("normal", 400);
        // Both ends of the axis: the platform may pick one by the font size.
        let small = width("'opsz' 14", 400);
        let display = width("'opsz' 32", 400);
        assert!((display - small).abs() > 1.0, "{display} {small}");
        // The weight stays, and a `wght` axis wins over it, as in CSS.
        let bold = width("normal", 900);
        assert!((bold - normal).abs() > 1.0, "{bold} {normal}");
        assert!((width("'opsz' 32", 900) - display).abs() > 1.0);
        assert_eq!(width("'wght' 900", 400), bold);
        // Out of range is the nearest end; an axis the font lacks is ignored.
        assert_eq!(width("'opsz' 1000, 'GRAD' 150", 400), display);
        assert_eq!(width("normal", 400), normal);
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn font_features_change_measured_width_and_cache_key() {
        let engine = CoreTextEngine::default();
        let font = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery/fonts/Pacifico-Regular.ttf"),
        )
        .expect("OFL font fixture");
        engine.register_font(&font).unwrap();
        let width = |features| {
            let mut text = AttributedText::default();
            text.push(
                "1111",
                ResolvedTextStyle {
                    font_family: Some(FontFamily::new("Pacifico")),
                    font_size: Points(40.0),
                    font_feature_settings: nsh_core::FontFeatureSettings::parse(features).unwrap(),
                    ..Default::default()
                },
            );
            engine.measure(&engine.prepare(&text), None).width
        };
        let normal = width("normal");
        assert!(width("'sups' 1") > normal);
        assert_eq!(width("'sups' 0"), normal);
        assert_eq!(width("normal"), normal);
    }

    #[test]
    fn full_width_feature_changes_measurement_and_resets() {
        let engine = CoreTextEngine::default();
        let width = |settings| {
            let mut text = AttributedText::default();
            text.push(
                "Hello",
                ResolvedTextStyle {
                    font_family: Some(FontFamily::new("Hiragino Sans")),
                    font_size: Points(48.0),
                    font_feature_settings: nsh_core::FontFeatureSettings::parse(settings).unwrap(),
                    ..Default::default()
                },
            );
            engine.measure(&engine.prepare(&text), None).width.0
        };
        let normal = width("normal");
        let full = width("'fwid' 1");
        assert!(full > normal + 0.1, "normal {normal}, full {full}");
        assert_eq!(width("'fwid' 0"), normal);
        assert_eq!(width("'fwid' 1"), full);
        assert_eq!(width("normal"), normal);
    }

    #[test]
    fn explicit_kerning_off_and_letter_spacing() {
        let engine = CoreTextEngine::default();
        let width = |settings, spacing| {
            let mut text = AttributedText::default();
            text.push(
                "AV",
                ResolvedTextStyle {
                    font_family: Some(FontFamily::new("Times New Roman")),
                    font_size: Points(48.0),
                    font_feature_settings: nsh_core::FontFeatureSettings::parse(settings).unwrap(),
                    letter_spacing: Points(spacing),
                    ..Default::default()
                },
            );
            engine.measure(&engine.prepare(&text), None).width.0
        };
        let normal = width("normal", 0.0);
        let off = width("'kern' 0", 0.0);
        assert!(off > normal + 0.1, "normal {normal}, off {off}");
        assert_eq!(width("'kern' 1", 0.0), normal);
        for spacing in [-3.0, 3.0] {
            let spaced = width("normal", spacing);
            assert_eq!(width("'kern' 0", spacing), spaced);
            assert_eq!(width("'kern' 1", spacing), spaced);
        }
        assert_eq!(width("'kern' 0", 0.0), off);
        assert_eq!(width("normal", 0.0), normal);
    }

    fn layout(text: &str, ellipsize: Option<EllipsizeMode>) -> (CoreTextEngine, TextLayout) {
        let engine = CoreTextEngine::default();
        let mut text_value = AttributedText::default();
        text_value.push(
            text,
            ResolvedTextStyle {
                font_size: Points(20.0),
                ..Default::default()
            },
        );
        if let Some(mode) = ellipsize {
            text_value.max_lines = 1;
            text_value.ellipsize = mode;
        }
        let prepared = engine.prepare(&text_value);
        let size = if ellipsize.is_some() {
            Size::new(Points(65.0), Points(40.0))
        } else {
            engine.measure(&prepared, None)
        };
        let laid = engine.layout(&prepared, size);
        (engine, laid)
    }
    #[test]
    fn short_box_keeps_first_scaled_line_at_its_normal_position() {
        let engine = CoreTextEngine::default();
        for scale in [1.0, 23.0 / 17.0, 3.0] {
            let mut text = AttributedText {
                max_lines: 1,
                ..Default::default()
            };
            text.push(
                "Hello",
                ResolvedTextStyle {
                    font_size: Points(14.0 * scale),
                    line_height: Points(20.0 * scale),
                    ..Default::default()
                },
            );
            let prepared = engine.prepare(&text);
            let natural = engine.layout(&prepared, Size::new(Points(200.0), Points(100.0)));
            let short = engine.layout(&prepared, Size::new(Points(200.0), Points(20.0)));
            let expected = engine.lines(&natural);
            let actual = engine.lines(&short);
            assert_eq!(actual.len(), 1, "scale {scale}");
            assert_eq!(actual[0].end, 5);
            assert!((actual[0].y.0 - expected[0].y.0).abs() < 0.01);
            let caret = engine.caret_rect(&short, TextPosition::new(0, Affinity::Downstream));
            assert!(caret.is_some());
        }
    }

    #[test]
    fn short_box_still_truncates_and_zero_height_stays_empty() {
        let engine = CoreTextEngine::default();
        for mode in [
            EllipsizeMode::Tail,
            EllipsizeMode::Head,
            EllipsizeMode::Middle,
            EllipsizeMode::Clip,
        ] {
            let mut text = AttributedText {
                ellipsize: mode,
                ..Default::default()
            };
            text.push(
                "Hello world, another line of text",
                ResolvedTextStyle {
                    font_size: Points(28.0),
                    line_height: Points(40.0),
                    ..Default::default()
                },
            );
            let prepared = engine.prepare(&text);
            let short = engine.layout(&prepared, Size::new(Points(100.0), Points(20.0)));
            let layout = short.downcast::<CoreTextLayout>().unwrap();
            assert_eq!(layout.lines.len(), 1, "{mode:?}");
            assert!(layout.lines[0].truncated, "{mode:?}");
            let zero = engine.layout(&prepared, Size::new(Points(100.0), Points(0.0)));
            assert!(engine.lines(&zero).is_empty());
        }
    }

    #[test]
    fn bidi_ranges_follow_visual_runs() {
        let (engine, layout) = layout("abc אבג xyz", None);
        let mut rects = Vec::new();
        engine.range_rects(&layout, 0..5, &mut rects);
        assert_eq!(
            rects.len(),
            2,
            "a logical range crosses two disjoint visual runs: {rects:?}"
        );
        assert!(rects[0].origin.x + rects[0].size.width < rects[1].origin.x);
        let boxes = layout
            .downcast::<CoreTextLayout>()
            .unwrap()
            .range_boxes(0, 5);
        assert_eq!(
            boxes.iter().map(|r| (r.1, r.2)).collect::<Vec<_>>(),
            [(true, false), (false, true)]
        );
    }
    #[test]
    fn truncated_lines_keep_visible_suffix_offsets() {
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let (engine, layout) = layout("abcdefghijklmnopqrstuvwxyz", Some(mode));
            let line = &engine.lines(&layout)[0];
            let hit = engine.hit_test(
                &layout,
                Point::new(
                    line.x + line.width - Points(1.0),
                    line.y + line.height * 0.5,
                ),
            );
            assert!(hit.offset >= 24, "{mode:?}: {hit:?}");
            let mut rects = Vec::new();
            engine.range_rects(&layout, 25..26, &mut rects);
            assert!(!rects.is_empty(), "{mode:?}: visible final character");
            let caret = engine
                .caret_rect(&layout, TextPosition::new(26, Affinity::Downstream))
                .unwrap();
            assert!(
                caret.origin.x >= line.x + line.width - Points(1.0),
                "{mode:?}: {caret:?}"
            );
        }
    }
    /// A line cut with an ellipsis sits on the baseline of one that fits:
    /// texts of one style side by side stay level when one is cut.
    #[test]
    fn a_cut_line_keeps_the_baseline_of_one_that_fits() {
        let engine = CoreTextEngine::default();
        let mut moved = Vec::new();
        for size in 10..=20 {
            for extra in [2.0, 3.0, 4.0, 5.5, 6.0, 8.0, 10.0] {
                for (fits, long) in [
                    ("Hxg", "Hxg the subject contains an invoice number"),
                    ("H中文", "H主题包含发票并且发件人在合作伙伴名单里面"),
                ] {
                    let baseline = |content: &str| {
                        let style = ResolvedTextStyle {
                            font_size: Points(size as f32),
                            line_height: Points(size as f32 + extra),
                            ..Default::default()
                        };
                        let mut text = AttributedText {
                            paragraph_strut: Some(style),
                            max_lines: 1,
                            ellipsize: nsh_core::EllipsizeMode::Tail,
                            ..Default::default()
                        };
                        text.push(content, style);
                        let prepared = engine.prepare(&text);
                        let measured = engine.measure(&prepared, Some(Points(120.0)));
                        let layout = engine.layout(&prepared, measured);
                        let core = layout.downcast::<CoreTextLayout>().expect("layout");
                        assert_eq!(core.lines.len(), 1);
                        core.height - core.lines[0].origin.y
                    };
                    let (fits_at, cut_at) = (baseline(fits), baseline(long));
                    if (fits_at - cut_at).abs() > 0.01 {
                        moved.push(format!("{size}/+{extra} {fits}: {fits_at} -> {cut_at}"));
                    }
                }
            }
        }
        assert!(moved.is_empty(), "{moved:#?}");
    }

    #[test]
    fn head_ellipsis_does_not_highlight_omitted_characters() {
        let (engine, layout) = layout("abcdefghijklmnopqrstuvwxyz", Some(EllipsizeMode::Head));
        let mut rects = Vec::new();
        engine.range_rects(&layout, 0..1, &mut rects);
        assert!(
            rects.is_empty(),
            "the token has no source character: {rects:?}"
        );
    }
}

#[cfg(test)]
mod first_baseline {
    use super::*;

    fn baseline(size: f32) -> (f32, nsh_core::TextLine) {
        let engine = CoreTextEngine::default();
        let mut text = AttributedText::default();
        text.push(
            "Chat",
            ResolvedTextStyle {
                font_size: Points(size),
                ..Default::default()
            },
        );
        let prepared = engine.prepare(&text);
        let width = engine.measure(&prepared, None).width;
        let baseline = engine
            .first_baseline(&prepared, width)
            .expect("a first line");
        let laid = engine.layout(&prepared, engine.measure(&prepared, Some(width)));
        (baseline.0, engine.lines(&laid).remove(0))
    }

    /// What `align-items: baseline` lines a text up by, as on macOS.
    #[test]
    fn is_where_the_first_line_is_drawn_and_grows_with_the_font() {
        let (small, line) = baseline(12.0);
        // The line is drawn its ascender above its baseline.
        assert!(
            (small - (line.y.0 + line.ascender.0)).abs() < 0.01,
            "{small} {line:?}"
        );
        let (large, _) = baseline(24.0);
        assert!(large > small * 1.5, "{small} {large}");
    }

    /// A fixed line height puts its text on the device pixel a browser does,
    /// not on the whole point CoreText does: 12/16 stands 12.5 down on a 2x
    /// screen, where 13 left small labels low beside an icon. Every line
    /// does, whatever it holds, and the lines' boxes stay where they were.
    #[test]
    fn a_fixed_line_height_stands_on_the_browsers_device_pixel() {
        // The baselines Chromium 159 gives the system font at 1x, 2x and 3x.
        let third = 1.0 / 3.0;
        for (size, line_height, browser) in [
            (11.0, 15.0, [12.0, 11.5, 11.0 + 2.0 * third]),
            (12.0, 16.0, [12.0, 12.5, 12.0 + third]),
            (12.0, 18.0, [13.0, 13.5, 13.0 + third]),
            (13.0, 20.0, [15.0, 15.0, 15.0]),
            (13.0, 21.0, [15.0, 15.5, 15.0 + third]),
            (14.0, 20.0, [15.0, 15.0, 15.0 + third]),
            (18.0, 28.0, [20.0, 20.5, 20.0 + 2.0 * third]),
            (20.0, 28.0, [21.0, 21.5, 21.0 + third]),
            // The font's own line height, rounded, which CoreText places in
            // another way.
            (12.0, 15.0, [12.0, 12.0, 12.0]),
            (14.0, 17.0, [14.0, 13.5, 13.0 + 2.0 * third]),
        ] {
            let root = ResolvedTextStyle {
                font_size: Points(size),
                line_height: Points(line_height),
                ..Default::default()
            };
            let small = ResolvedTextStyle {
                font_size: Points(size - 2.0),
                ..root
            };
            for (scale, browser) in [1.0, 2.0, 3.0].into_iter().zip(browser) {
                let engine = CoreTextEngine::on_screen(DeviceScale::new(scale));
                for (content, style, max_lines) in [
                    ("Hxg", root, 0),
                    ("\u{4e2d}\u{6587}", root, 0),
                    ("code", small, 0),
                    ("two lines of text, wrapped", root, 0),
                    ("cut with an ellipsis at the end", root, 1),
                    (
                        "cut on its second line, \u{4e2d}\u{6587}\u{5b57} too long",
                        root,
                        2,
                    ),
                ] {
                    let mut text = AttributedText {
                        paragraph_strut: Some(root),
                        max_lines,
                        ..Default::default()
                    };
                    text.push(content, style);
                    let prepared = engine.prepare(&text);
                    let width = Points(size * 7.0);
                    let layout = engine.layout(&prepared, engine.measure(&prepared, Some(width)));
                    let what = format!("{content:?} {size}/{line_height} at {scale}x");
                    let first = engine.first_baseline(&prepared, width).expect("a line").0;
                    assert!(
                        (first - browser).abs() < 0.01,
                        "{what}: {first}, not {browser}"
                    );
                    for (i, line) in engine.lines(&layout).iter().enumerate() {
                        let top = i as f32 * line_height;
                        assert!(
                            (line.y.0 - top).abs() < 0.01
                                && (line.height.0 - line_height).abs() < 0.01
                                && (line.ascender.0 - browser).abs() < 0.01,
                            "{what}: line {i} is {line:?}"
                        );
                        // As tall as the line, where it was: the caret and
                        // the selection behind it.
                        let caret = engine
                            .caret_rect(
                                &layout,
                                TextPosition::new(line.start, Affinity::Downstream),
                            )
                            .expect("a caret");
                        let mut selected = Vec::new();
                        engine.range_rects(&layout, line.start..line.start + 1, &mut selected);
                        for bounds in [caret, selected[0]] {
                            assert!(
                                (bounds.origin.y.0 - top).abs() < 0.01
                                    && (bounds.size.height.0 - line_height).abs() < 0.01,
                                "{what}: line {i} has {bounds:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A font's line gap has no part in it, as in a browser: CoreText adds the
    /// gap below the line. Hiragino Sans has half an em of it.
    #[test]
    fn a_line_gap_does_not_move_a_fixed_line_height() {
        // The baselines Chromium 159 gives these fonts at 1x, 2x and 3x.
        let third = 1.0 / 3.0;
        for (family, size, line_height, browser) in [
            (
                "Hiragino Sans",
                12.0,
                16.0,
                [13.0, 12.5, 12.0 + 2.0 * third],
            ),
            ("Hiragino Sans", 14.0, 20.0, [15.0, 15.5, 15.0 + third]),
            ("Hiragino Sans", 16.0, 24.0, [18.0, 18.0, 18.0]),
            ("Arial", 10.5, 14.0, [11.0, 10.5, 10.0 + 2.0 * third]),
            ("Arial", 14.0, 20.0, [15.0, 14.5, 14.0 + 2.0 * third]),
        ] {
            let root = ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new(family)),
                font_size: Points(size),
                line_height: Points(line_height),
                ..Default::default()
            };
            let small = ResolvedTextStyle {
                font_size: Points(size - 2.0),
                ..root
            };
            for (scale, browser) in [1.0, 2.0, 3.0].into_iter().zip(browser) {
                let engine = CoreTextEngine::on_screen(DeviceScale::new(scale));
                for (content, style, max_lines) in [
                    ("Hxg", root, 0),
                    ("code", small, 0),
                    ("two lines of text, wrapped", root, 0),
                    ("cut with an ellipsis at the end", root, 1),
                ] {
                    let mut text = AttributedText {
                        paragraph_strut: Some(root),
                        max_lines,
                        ..Default::default()
                    };
                    text.push(content, style);
                    let prepared = engine.prepare(&text);
                    let width = Points(size * 7.0);
                    let layout = engine.layout(&prepared, engine.measure(&prepared, Some(width)));
                    let first = engine.first_baseline(&prepared, width).expect("a line").0;
                    let line = &engine.lines(&layout)[0];
                    for baseline in [first, line.y.0 + line.ascender.0] {
                        assert!(
                            (baseline - browser).abs() < 0.01,
                            "{content:?} {family} {size}/{line_height} at {scale}x: {baseline}, \
                             not {browser}"
                        );
                    }
                }
            }
        }
    }

    /// An attachment moves with the text it stands on, and one as tall as
    /// the line above its baseline keeps the text on CoreText's whole point:
    /// it would stick out of the box half a point.
    #[test]
    fn an_attachment_keeps_its_place_on_the_moved_line() {
        let engine = CoreTextEngine::on_screen(DeviceScale::new(2.0));
        let style = ResolvedTextStyle {
            font_size: Points(12.0),
            line_height: Points(16.0),
            ..Default::default()
        };
        for (height, baseline) in [(10.0, 12.5), (12.5, 12.5), (13.0, 13.0)] {
            let mut text = AttributedText::default();
            text.push("Ask ", style);
            let mut alignments = nsh_core::AttachmentAlignments::default();
            alignments.push(
                &mut text,
                Size::new(Points(10.0), Points(height)),
                nsh_core::VerticalAlign::Baseline,
                style,
            );
            let prepared = engine.prepare_aligned(&text, &alignments);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let line = &engine.lines(&layout)[0];
            assert_eq!((size.height.0, line.y.0, line.height.0), (16.0, 0.0, 16.0));
            assert_eq!(line.ascender.0, baseline, "{height} pt");
            let top = engine.attachments(&layout)[0].expect("shown").y.0;
            assert_eq!(top, baseline - height, "{height} pt");
        }
    }
}

#[cfg(test)]
mod truncated_tail {
    use nsh_core::{AttachmentAlignments, TextLine, VerticalAlign};

    use super::*;

    /// What ends the text after the long, small run of words.
    #[derive(Clone, Copy, Debug)]
    enum End {
        /// A word in the same font: the control.
        Same,
        /// A word in a font three times the size.
        Big,
        /// An attachment twice as tall as the line.
        Tall,
    }

    const WORDS: &str = "alpha beta gamma delta epsilon zeta eta theta iota kappa ";

    fn text(
        end: End,
        mode: EllipsizeMode,
        max_lines: u32,
        line_height: f32,
    ) -> (AttributedText, AttachmentAlignments) {
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            line_height: Points(line_height),
            ..Default::default()
        };
        let mut t = AttributedText {
            max_lines,
            ellipsize: mode,
            ..Default::default()
        };
        let mut a = AttachmentAlignments::default();
        t.push(WORDS, style);
        t.push(WORDS, style);
        match end {
            End::Same => t.push("omega", style),
            End::Big => t.push(
                "OMEGA",
                ResolvedTextStyle {
                    font_size: Points(42.0),
                    ..style
                },
            ),
            End::Tall => {
                t.push("omega ", style);
                a.push(
                    &mut t,
                    Size::new(Points(20.0), Points(40.0)),
                    VerticalAlign::Baseline,
                    style,
                );
            }
        }
        (t, a)
    }

    struct Laid {
        size: Size<Points>,
        lines: Vec<TextLine>,
        attachments: Vec<Option<Point<Points>>>,
    }

    impl Laid {
        fn last(&self) -> &TextLine {
            self.lines.last().expect("a line")
        }

        fn baseline(&self) -> f32 {
            self.last().y.0 + self.last().ascender.0
        }

        /// The last line's glyph box sits below the line above it and
        /// inside the box.
        fn fits(&self) -> bool {
            let last = self.last();
            let (top, bottom) = (last.y.0, last.y.0 + last.ascender.0 + last.descender.0);
            let above = self
                .lines
                .iter()
                .rev()
                .nth(1)
                .map_or(0.0, |l| l.y.0 + l.ascender.0 + l.descender.0);
            top >= above - 0.5 && bottom <= self.size.height.0 + 0.5
        }
    }

    /// Lays the text out in `size`, or the box it measures 150 wide.
    fn lay((t, a): (AttributedText, AttachmentAlignments), size: Option<Size<Points>>) -> Laid {
        let engine = CoreTextEngine::default();
        let prepared = engine.prepare_aligned(&t, &a);
        let size = size.unwrap_or_else(|| {
            let size = engine.measure(&prepared, Some(Points(150.0)));
            // Measuring as wide as it measured keeps its truncation.
            assert_eq!(engine.measure(&prepared, Some(size.width)), size);
            size
        });
        let layout = engine.layout(&prepared, size);
        Laid {
            size,
            lines: engine.lines(&layout),
            attachments: engine.attachments(&layout),
        }
    }

    /// `ellipsis-start` and `ellipsis-middle` keep the end of the text on
    /// the last line: a larger font or a taller attachment there grows
    /// the measured box, below the line above, as on a line not
    /// truncated. A fixed `lineHeight` holds a larger font as on any line.
    /// The ellipsis takes the font of the text's end, in every mode.
    #[test]
    fn a_kept_end_fits_in_the_measured_box() {
        for line_height in [0.0, 20.0] {
            for max_lines in [1, 2] {
                let same = lay(
                    text(End::Same, EllipsizeMode::Tail, max_lines, line_height),
                    None,
                );
                if line_height > 0.0 {
                    assert_eq!(same.size.height.0, line_height * max_lines as f32);
                }
                for mode in [
                    EllipsizeMode::Head,
                    EllipsizeMode::Middle,
                    EllipsizeMode::Tail,
                ] {
                    for end in [End::Same, End::Big, End::Tall] {
                        let what = format!(
                            "{mode:?}, {max_lines} lines, {end:?}, lineHeight {line_height}"
                        );
                        let laid = lay(text(end, mode, max_lines, line_height), None);
                        assert_eq!(laid.lines.len(), max_lines as usize, "{what}");
                        let grows = match end {
                            End::Same => false,
                            End::Big => line_height == 0.0,
                            End::Tall => mode != EllipsizeMode::Tail,
                        };
                        if !grows {
                            assert_eq!(laid.size, same.size, "{what}");
                            assert_eq!(laid.baseline(), same.baseline(), "{what}");
                            continue;
                        }
                        assert!(
                            laid.size.height.0 > same.size.height.0 + 20.0,
                            "{what}: {:?}",
                            laid.size
                        );
                        assert!(laid.fits(), "{what}: {:?} in {:?}", laid.lines, laid.size);
                        if let End::Tall = end {
                            let top = laid.attachments[0].expect("kept").y.0;
                            let above = laid
                                .lines
                                .iter()
                                .rev()
                                .nth(1)
                                .map_or(0.0, |l| l.y.0 + l.height.0);
                            assert!(
                                top >= above - 0.5 && top + 40.0 <= laid.size.height.0 + 0.5,
                                "{what}: {top} in {:?}",
                                laid.size
                            );
                        }
                    }
                }
            }
        }
    }

    /// A CJK-only line can be shorter than the Latin ellipsis in its font.
    #[test]
    fn taller_ellipsis_token_fits_in_measured_box() {
        for (font_size, font_weight) in [(20.0, 400), (14.0, 900), (14.0, 450), (14.0, 500)] {
            for line_height in [0.0, 24.0] {
                for max_lines in [1, 2] {
                    for mode in [
                        EllipsizeMode::Tail,
                        EllipsizeMode::Head,
                        EllipsizeMode::Middle,
                    ] {
                        let mut t = AttributedText {
                            max_lines,
                            ellipsize: mode,
                            locale: nsh_core::platform::Locale::parse("zh-CN"),
                            ..Default::default()
                        };
                        t.push(
                            "测试完整中文截断文字高度问题应该能正常测量显示中文截断文字高度问题中文文字中文文字中文文字",
                            ResolvedTextStyle {
                                font_size: Points(font_size),
                                font_weight,
                                line_height: Points(line_height),
                                ..Default::default()
                            },
                        );
                        let laid = lay((t, AttachmentAlignments::default()), None);
                        let what = format!(
                            "{font_size}pt weight {font_weight}, {mode:?}, {max_lines} lines, lineHeight {line_height}"
                        );
                        assert_eq!(laid.lines.len(), max_lines as usize, "{what}");
                        assert!(laid.fits(), "{what}: {:?} in {:?}", laid.lines, laid.size);
                        if line_height > 0.0 {
                            assert_eq!(
                                laid.size.height.0,
                                line_height * max_lines as f32,
                                "{what}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// System faces keep the native UI font's variation and CJK metrics.
    #[test]
    fn system_font_standard_weights_keep_cjk_ui_metrics() {
        let engine = CoreTextEngine::default();
        for weight in [100, 200, 300, 400, 500, 600, 700, 800, 900] {
            for family in [
                FamilyName::System,
                FamilyName::Monospace,
                FamilyName::Serif,
                FamilyName::Rounded,
            ] {
                let native = generic_font(family, 14.0, weight);
                for slanted in [false, true] {
                    let expected = if slanted {
                        nsh_platform_apple::core_text::italic(&native)
                    } else {
                        native.clone()
                    };
                    let family_name = match family {
                        FamilyName::System => "system-ui",
                        FamilyName::Monospace => "monospace",
                        FamilyName::Serif => "serif",
                        FamilyName::Rounded => "ui-rounded",
                        _ => unreachable!(),
                    };
                    let style = ResolvedTextStyle {
                        font_size: Points(14.0),
                        font_weight: weight,
                        font_family: Some(FontFamily::new(family_name)),
                        italic: slanted,
                        ..Default::default()
                    };
                    let actual = make_font(&style);
                    // SAFETY: valid native and selected fonts.
                    unsafe {
                        assert_eq!(
                            actual.variation(),
                            expected.variation(),
                            "{family_name} weight {weight} italic {slanted}"
                        );
                    }
                    // Compare at the actual CJK fallback, rather than assuming every
                    // generic design has the same Latin and CJK metrics.
                    let mut text = AttributedText {
                        locale: nsh_core::platform::Locale::parse("zh-CN"),
                        ..Default::default()
                    };
                    text.push("中文字", style);
                    let prepared = engine.prepare(&text);
                    let size = engine.measure(&prepared, None);
                    let line = |font: &CTFont| {
                        let attr = CFMutableAttributedString::new(None, 0).unwrap();
                        let range = CFRange {
                            location: 0,
                            length: 3,
                        };
                        // SAFETY: valid attributed string, range and font.
                        unsafe {
                            CFMutableAttributedString::replace_string(
                                Some(&attr),
                                WHOLE,
                                Some(&CFString::from_static_str("中文字")),
                            );
                            CFMutableAttributedString::set_attribute(
                                Some(&attr),
                                range,
                                Some(kCTFontAttributeName),
                                Some(font.as_ref()),
                            );
                            CFMutableAttributedString::set_attribute(
                                Some(&attr),
                                range,
                                Some(kCTLanguageAttributeName),
                                Some(CFString::from_static_str("zh-CN").as_ref()),
                            );
                        }
                        if slanted {
                            slant_fallbacks(&attr, range, font);
                        }
                        // SAFETY: valid attributed string.
                        unsafe {
                            CTFramesetter::with_attributed_string(&attr)
                                .suggest_frame_size_with_constraints(
                                    WHOLE,
                                    None,
                                    CGSize::new(CGFloat::MAX, CGFloat::MAX),
                                    std::ptr::null_mut(),
                                )
                                .height
                        }
                    };
                    let expected_height = line(&expected);
                    assert_eq!(
                        line(&actual),
                        expected_height,
                        "{family_name} weight {weight} italic {slanted}"
                    );
                    assert!(
                        (size.height.0 as CGFloat - expected_height).abs() <= 1.0,
                        "{family_name} weight {weight} italic {slanted}: {size:?} expected {expected_height}"
                    );
                }
            }
        }
    }

    /// Keep the selected system face in either position of a family list.
    #[test]
    fn system_face_in_a_family_list_keeps_its_weight() {
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            font_weight: 500,
            ..Default::default()
        };
        let system = system_font(14.0, 500);
        let default_font = make_font(&style);
        let (primary, _) = listed_fonts("system-ui, Helvetica", &style).unwrap();
        let (_, fallback) = listed_fonts("Helvetica, system-ui", &style).unwrap();
        // SAFETY: valid selected UI fonts.
        unsafe {
            let native = system.variation();
            assert_eq!(default_font.variation(), native);
            assert_eq!(primary.variation(), native);
            assert_eq!(fallback[0].variation(), native);
        }
    }

    /// A box too short for the text (`max_lines` 0) ellipsizes its last
    /// fitting line; a taller end it keeps sits below the line above.
    #[test]
    fn a_kept_end_in_a_short_box_stays_below_the_line_above() {
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            for end in [End::Big, End::Tall] {
                let laid = lay(
                    text(end, mode, 0, 0.0),
                    Some(Size::new(Points(150.0), Points(34.0))),
                );
                assert_eq!(laid.lines.len(), 2, "{mode:?} {end:?}");
                let first = &laid.lines[0];
                assert!(
                    laid.last().y.0 >= first.y.0 + first.ascender.0 + first.descender.0 - 0.5,
                    "{mode:?} {end:?}: {:?}",
                    laid.lines
                );
            }
        }
    }
}

#[cfg(test)]
mod cjk_locale_shaping {
    use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext};

    use super::*;

    fn rasterize_line(tag: &str, sample: &str) -> Vec<u8> {
        let engine = CoreTextEngine::default();
        let mut text = AttributedText {
            locale: nsh_core::platform::Locale::parse(tag),
            ..Default::default()
        };
        let style = ResolvedTextStyle {
            color: nsh_core::Color::rgba(255, 255, 255, 255),
            ..Default::default()
        };
        text.push(sample, style);
        let attr =
            engine.attributed_string(&text, &nsh_core::AttachmentAlignments::default(), None);
        // SAFETY: valid attributed string built by CoreTextEngine.
        let line = unsafe { CTLine::with_attributed_string(attr.as_ref()) };
        let width = 128usize;
        let height = 32usize;
        let mut pixels = vec![0u8; width * height];
        let space = CGColorSpace::new_device_gray().expect("gray colorspace");
        // SAFETY: `pixels` is valid for `width * height` 8-bit grayscale bytes.
        let ctx = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                width,
                height,
                8,
                width,
                Some(&space),
                0,
            )
        }
        .expect("bitmap context");
        CGContext::set_gray_fill_color(Some(&ctx), 1.0, 1.0);
        CGContext::set_text_position(Some(&ctx), 4.0, 8.0);
        // SAFETY: valid CTLine and CGContext.
        unsafe { line.draw(&ctx) };
        pixels
    }

    #[test]
    fn cjk_locales_render_distinct_han_variant_glyph_bitmaps() {
        let renders: Vec<(&str, Vec<u8>)> = ["zh-CN", "zh-TW", "zh-HK", "ja", "ko"]
            .into_iter()
            .map(|tag| {
                let pixels = rasterize_line(tag, "直骨海刃");
                assert!(
                    pixels.iter().any(|&p| p > 0),
                    "{tag} rendered an empty bitmap"
                );
                (tag, pixels)
            })
            .collect();
        let by_tag = |target: &str| {
            renders
                .iter()
                .find(|(t, _)| *t == target)
                .map(|(_, p)| p.as_slice())
                .unwrap()
        };
        assert_ne!(by_tag("zh-CN"), by_tag("zh-TW"));
        assert_ne!(by_tag("zh-TW"), by_tag("zh-HK"));
        assert_ne!(by_tag("zh-CN"), by_tag("ja"));
        assert_ne!(by_tag("ja"), by_tag("ko"));
    }
}

#[cfg(test)]
mod frame_measure {
    use std::time::Instant;

    use nsh_core::{AttachmentAlignments, VerticalAlign};

    use super::*;

    #[test]
    fn hard_break_ellipsis_content_width_includes_the_token() {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(18.0),
            line_height: Points(24.0),
            ..Default::default()
        };
        for (hard, full) in [
            ("First\n\nThird", "First…"),
            ("Alpha beta\n\nGamma", "Alpha beta…"),
            ("第一行中文\n第二行中文", "第一行中文…"),
        ] {
            let mut th = AttributedText {
                max_lines: 1,
                ellipsize: EllipsizeMode::Tail,
                ..Default::default()
            };
            th.push(hard, style);
            let mut tr = AttributedText {
                max_lines: 1,
                ellipsize: EllipsizeMode::Tail,
                ..Default::default()
            };
            tr.push(full, style);
            let ph = engine.prepare(&th);
            let pr = engine.prepare(&tr);
            let mh = engine.measure(&ph, Some(Points(200.0)));
            let mr = engine.measure(&pr, Some(Points(200.0)));
            assert!(
                (mh.width.0 - mr.width.0).abs() < 0.05,
                "{hard:?}: measured {} vs full line + ellipsis {}",
                mh.width.0,
                mr.width.0
            );
            let narrow = engine.measure(&ph, Some(Points(60.0)));
            assert!(
                narrow.width.0 <= 60.01,
                "{hard:?}: narrow constraint exceeded: {}",
                narrow.width.0
            );
        }
    }

    #[test]
    fn hard_break_ellipsis_multiline_width_keeps_widest_line() {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(18.0),
            line_height: Points(24.0),
            ..Default::default()
        };
        for (hard, widest) in [
            (
                "A much longer first line\nShort\nThird",
                "A much longer first line",
            ),
            (
                "Short\nA much longer last line\nThird",
                "A much longer last line…",
            ),
        ] {
            let mut th = AttributedText {
                max_lines: 2,
                ellipsize: EllipsizeMode::Tail,
                ..Default::default()
            };
            th.push(hard, style);
            let mut tr = AttributedText {
                max_lines: 2,
                ellipsize: EllipsizeMode::Tail,
                ..Default::default()
            };
            tr.push(widest, style);
            let ph = engine.prepare(&th);
            let pr = engine.prepare(&tr);
            let mh = engine.measure(&ph, Some(Points(400.0)));
            let mw = engine.measure(&pr, Some(Points(400.0)));
            assert!(
                mh.width.0 >= mw.width.0 - 0.05,
                "{hard:?}: box {} narrower than widest line {} ({widest:?})",
                mh.width.0,
                mw.width.0
            );
        }
    }

    /// The measure before it read the size from a frame: CoreText's own
    /// suggestion.
    fn suggested(p: &Prepared, max_width: Option<Points>) -> Size<Points> {
        let width = max_width.map_or(CGFloat::MAX, |w| w.0 as CGFloat);
        let last = (p.max_lines > 0).then(|| p.last_line(p.max_lines, width));
        let range = last.as_ref().map_or(WHOLE, |last| CFRange {
            location: 0,
            length: last.end,
        });
        // SAFETY: a range within the string, no frame attributes.
        let mut size = unsafe {
            p.framesetter.suggest_frame_size_with_constraints(
                range,
                None,
                CGSize::new(width, CGFloat::MAX),
                std::ptr::null_mut(),
            )
        };
        if let Some(last) = last
            .as_ref()
            .filter(|last| cuts_before_paragraph(&p.string, last.start, p.ellipsize))
            && let Some(line) = p.truncate(
                CFRange {
                    location: last.start,
                    length: last.end - last.start,
                },
                width,
            )
        {
            size.width = size.width.max(trimmed_line_width(&line));
        }
        let (up, down) = last.map_or((0.0, 0.0), |last| {
            p.truncation_growth(last, size.width as f32 as CGFloat, None)
        });
        Size::new(
            Points(size.width as f32),
            Points((size.height as f32) + (up + down) as f32),
        )
    }

    /// What a layout shows: each line's characters, place and width, and
    /// where the attachments go.
    fn shown(layout: &TextLayout) -> Vec<String> {
        let laid = layout
            .downcast::<CoreTextLayout>()
            .expect("a CoreText layout");
        let mut out: Vec<String> = laid
            .lines
            .iter()
            .map(|l| {
                // SAFETY: a valid line and null out-params.
                let width = unsafe {
                    l.line.typographic_bounds(
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                format!(
                    "{:?} {:?} {:?} {} {} {width}",
                    l.range, l.origin, l.strut_ascent, l.caret_end, l.truncated
                )
            })
            .collect();
        out.push(format!("{} {:?}", laid.height, laid.attachments));
        out
    }

    /// Laid out as wide as it measured, a text keeps the lines it was
    /// measured with, though CoreText breaks one of them on more than the
    /// width it takes (#6694: a `，` after Latin letters in a line of Han).
    #[test]
    fn a_text_laid_out_as_wide_as_it_measured_keeps_its_lines() {
        let engine = CoreTextEngine::default();
        for (size, line_height) in [(17.0, 22.0), (14.0, 0.0)] {
            let mut t = AttributedText::default();
            t.push(
                "继续，注意沙盒里浏览器没有webgpu，所以可以写好我来验证",
                ResolvedTextStyle {
                    font_size: Points(size),
                    line_height: Points(line_height),
                    ..Default::default()
                },
            );
            let p = engine.prepare(&t);
            let lines = |size: Size<Points>| {
                *p.typesetting.borrow_mut() = Typesetting::default();
                engine
                    .layout(&p, size)
                    .downcast::<CoreTextLayout>()
                    .expect("a CoreText layout")
                    .lines
                    .iter()
                    .map(|l| (l.range.location, l.range.length))
                    .collect::<Vec<_>>()
            };
            for max in (160..=320).step_by(2).map(|w| Points(w as f32)) {
                let measured = engine.measure(&p, Some(max));
                assert!(measured.width <= max, "{measured:?} in {max:?}");
                assert_eq!(
                    lines(measured),
                    lines(Size::new(max, Points(1000.0))),
                    "{size} pt at {max:?}, measured {measured:?}"
                );
            }
        }
    }

    /// Measuring from a frame's lines gives CoreText's suggested size,
    /// and laying the text out in a box that frame holds reuses it with
    /// the same lines in the same places as typesetting it again.
    #[test]
    fn a_measuring_frame_sizes_and_lays_out_as_coretext() {
        let engine = CoreTextEngine::default();
        let texts = [
            "",
            "a",
            "\n",
            "The quick brown fox jumps over the lazy dog, and keeps running through the long grass.",
            "first line\nsecond line that is rather longer\n\nafter a blank line\n",
            "trailing spaces     ",
            "第 12 条消息：开始处理 T-1012，很快完成。窗口尺寸变化时每一段文字都要按新的宽度重新折行。",
            "مرحبا بالعالم هذا نص عربي طويل بما يكفي ليلتف على عدة أسطر",
            "mixed English and עברית text 😀 with emoji 👍🏽 and https://example.com/a/very/long/path",
            "short\u{2028}a much longer line after a line separator\u{2029}and a paragraph",
        ];
        let (mut cases, mut reused) = (0, 0);
        for text in texts {
            for (lh, multiple, spacing) in [(0.0, 0.0, 0.0), (20.0, 0.0, 0.0), (0.0, 1.5, 0.3)] {
                for align in [
                    TextAlign::Auto,
                    TextAlign::Center,
                    TextAlign::Right,
                    TextAlign::Justify,
                ] {
                    for end in 0..3 {
                        for (rtl, direction) in [(false, None), (true, Some(true))] {
                            for indent in [None, Some(Points(13.5))] {
                                for (max_lines, ellipsize) in [
                                    (0, EllipsizeMode::Tail),
                                    (2, EllipsizeMode::Tail),
                                    (1, EllipsizeMode::Middle),
                                ] {
                                    let style = ResolvedTextStyle {
                                        font_size: Points(14.0),
                                        line_height: Points(lh),
                                        line_height_multiple: multiple,
                                        letter_spacing: Points(spacing),
                                        ..Default::default()
                                    };
                                    let mut t = AttributedText {
                                        align,
                                        rtl,
                                        writing_direction: direction,
                                        max_lines,
                                        ellipsize,
                                        paragraph_strut: (lh == 20.0).then_some(style),
                                        ..Default::default()
                                    };
                                    let mut a = AttachmentAlignments::default();
                                    t.push(text, style);
                                    if end == 1 {
                                        t.push(
                                            " BIG",
                                            ResolvedTextStyle {
                                                font_size: Points(30.0),
                                                ..style
                                            },
                                        );
                                        a.push(
                                            &mut t,
                                            Size::new(Points(20.0), Points(40.0)),
                                            VerticalAlign::Middle,
                                            style,
                                        );
                                    } else if end == 2 {
                                        t.push(
                                            " small",
                                            ResolvedTextStyle {
                                                font_size: Points(9.0),
                                                ..style
                                            },
                                        );
                                    }
                                    let p = prepare_options(&engine, &t, &a, indent);
                                    for width in
                                        [None, Some(37.0), Some(80.5), Some(150.0), Some(333.0)]
                                    {
                                        let width = width.map(Points);
                                        cases += 1;
                                        let measured = engine.measure(&p, width);
                                        let want = suggested(&p, width);
                                        assert!(
                                            (measured.width.0 - want.width.0).abs() < 0.01
                                                && measured.height == want.height,
                                            "{text:?} {t:?} at {width:?}: measured {measured:?} vs {want:?}"
                                        );
                                        let full = width.unwrap_or(measured.width);
                                        let boxes = [
                                            measured,
                                            Size::new(full, measured.height),
                                            Size::new(
                                                Points((measured.width.0 * 2.0).ceil() / 2.0),
                                                measured.height + Points(0.3),
                                            ),
                                        ];
                                        for size in boxes {
                                            engine.measure(&p, width);
                                            reused += p
                                                .typesetting
                                                .borrow()
                                                .measured
                                                .as_ref()
                                                .is_some_and(|m| {
                                                    m.fits(
                                                        size.width.0 as CGFloat,
                                                        size.height.0 as CGFloat,
                                                        p.flush_left,
                                                    )
                                                })
                                                as usize;
                                            let laid = shown(&engine.layout(&p, size));
                                            *p.typesetting.borrow_mut() = Typesetting::default();
                                            let fresh = shown(&engine.layout(&p, size));
                                            assert_eq!(
                                                laid, fresh,
                                                "{text:?} {t:?} at {width:?} in {size:?}"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // Left-aligned text not cut by `numberOfLines` takes the measured
        // frame.
        assert!(reused * 5 > cases * 3, "{reused} of {} boxes", cases * 3);
    }

    /// Measuring and laying out a page of paragraphs as before (CoreText's
    /// suggested size, then a frame typeset again at that size) and as now
    /// (the measure's frame, laid out from again).
    ///
    /// `cargo test --release -p nsh-platform-ios --lib --target aarch64-apple-ios-macabi bench_measure_and_layout -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_measure_and_layout() {
        let engine = CoreTextEngine::default();
        let paragraph = "The quick brown fox jumps over the lazy dog, and keeps running \
                         through the long grass. "
            .repeat(6);
        let prepared: Vec<Prepared> = (0..200)
            .map(|i| {
                let mut t = AttributedText::default();
                t.push(
                    &paragraph,
                    ResolvedTextStyle {
                        font_size: Points(14.0 + (i % 4) as f32),
                        ..Default::default()
                    },
                );
                engine.prepare(&t)
            })
            .collect();
        let width = Some(Points(320.0));
        let rounds = 20;
        let start = Instant::now();
        for _ in 0..rounds {
            for p in &prepared {
                let size = suggested(p, width);
                *p.typesetting.borrow_mut() = Typesetting::default();
                std::hint::black_box(engine.layout(p, size));
            }
        }
        let before = start.elapsed();
        let start = Instant::now();
        for _ in 0..rounds {
            for p in &prepared {
                let size = engine.measure(p, width);
                std::hint::black_box(engine.layout(p, size));
            }
        }
        let after = start.elapsed();
        println!(
            "measure and layout of {} paragraphs x {rounds}: suggested size and a new frame \
             {before:?}; the measuring frame reused {after:?}",
            prepared.len()
        );
    }
}

#[cfg(test)]
mod hanging {

    use super::*;

    /// DiffView's first part of a soft-wrapped line (#6110): measured
    /// without its trailing space, the line reaches past the box, which
    /// the text view's overflow layer takes in while it is highlighted.
    #[test]
    fn a_line_that_wrapped_at_a_space_hangs_it_past_its_box() {
        let engine = CoreTextEngine::default();
        let mut text = AttributedText::default();
        text.push(
            "time zone ",
            ResolvedTextStyle {
                font_size: Points(13.0),
                ..Default::default()
            },
        );
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let laid = layout.downcast::<CoreTextLayout>().unwrap();
        assert_eq!(laid.lines.len(), 1);
        let reach = laid.hanging_reach();
        assert!(reach > size.width.0 as CGFloat + 2.0, "{reach} in {size:?}");

        // Without trailing whitespace, it reaches the box's edge only.
        let mut text = AttributedText::default();
        text.push(
            "time zone",
            ResolvedTextStyle {
                font_size: Points(13.0),
                ..Default::default()
            },
        );
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let laid = layout.downcast::<CoreTextLayout>().unwrap();
        assert!(laid.hanging_reach() <= size.width.0 as CGFloat + 0.5);
    }
}

#[cfg(test)]
mod hard_break_clamp_tests {
    use objc2_core_text::CTRun;

    use super::*;

    fn non_token_runs(line: &CTLine) -> Vec<CFRange> {
        let token: *const CFString = ellipsis_key();
        // SAFETY: valid line.
        unsafe {
            let runs = line.glyph_runs();
            (0..runs.count())
                .filter_map(|i| {
                    let r = &*runs.value_at_index(i).cast::<CTRun>();
                    if r.attributes().contains_ptr_key(token.cast()) || r.glyph_count() <= 0 {
                        None
                    } else {
                        Some(r.string_range())
                    }
                })
                .collect()
        }
    }

    fn lay_case(
        content: &str,
        mode: EllipsizeMode,
        max_lines: u32,
        width: f32,
        direction: Option<bool>,
    ) -> (CoreTextEngine, TextLayout, f32) {
        let engine = CoreTextEngine::default();
        let mut text = AttributedText {
            max_lines,
            ellipsize: mode,
            writing_direction: direction,
            ..Default::default()
        };
        text.push(
            content,
            ResolvedTextStyle {
                font_size: Points(16.0),
                line_height: Points(20.0),
                ..Default::default()
            },
        );
        let prepared = engine.prepare(&text);
        let measured = engine.measure(&prepared, Some(Points(width)));
        let laid = engine.layout(&prepared, Size::new(Points(width), measured.height));
        (engine, laid, measured.height.0)
    }

    fn assert_runs_within(
        laid: &TextLayout,
        line_idx: usize,
        lo: CFIndex,
        hi: CFIndex,
        token: bool,
    ) -> Vec<CFRange> {
        let core = laid.downcast::<CoreTextLayout>().unwrap();
        let l = &core.lines[line_idx];
        assert_eq!(
            nsh_platform_apple::core_text::line_has_ellipsis_token(&l.line),
            token,
            "token flag line {line_idx}"
        );
        let runs = non_token_runs(&l.line);
        for r in &runs {
            assert!(
                r.location >= lo && r.location + r.length <= hi,
                "non-token run {}..{} outside {lo}..{hi}",
                r.location,
                r.location + r.length
            );
        }
        runs
    }

    #[test]
    fn narrow_paragraph_tail_ellipsizes_without_second_paragraph() {
        let (engine, laid, h) = lay_case("First\nSecond", EllipsizeMode::Tail, 1, 200.0, None);
        assert!((h - 20.0).abs() < 0.1, "measured height {h}");
        assert_eq!(engine.lines(&laid).len(), 1);
        assert_runs_within(&laid, 0, 0, 5, true);
        let core = laid.downcast::<CoreTextLayout>().unwrap();
        // Drawn glyphs cover `First` (source 0..5).
        let runs = non_token_runs(&core.lines[0].line);
        let min_a = runs.iter().map(|r| r.location).min().unwrap();
        let max_b = runs.iter().map(|r| r.location + r.length).max().unwrap();
        assert_eq!((min_a, max_b), (0, 5));
    }

    #[test]
    fn tight_box_tail_never_pulls_next_paragraph_chars_before_ellipsis() {
        for (text, end_of_first, width) in [
            ("First\nSecond paragraph words", 5, 55.0),
            ("First\nSecond paragraph words", 5, 65.0),
            ("First\nSecond paragraph words", 5, 90.0),
            ("First\r\nSecond", 5, 60.0),
        ] {
            let (engine, laid, _) = lay_case(text, EllipsizeMode::Tail, 1, width, None);
            assert_eq!(engine.lines(&laid).len(), 1, "{text:?} w={width}");
            assert_runs_within(&laid, 0, 0, end_of_first, true);
        }
        // Segment with hard break after it: Tail fills line 1 from within the
        // segment up to its hard break, never into the next paragraph.
        let text = "First paragraph is much longer than the box\nSecond line";
        let seg_end = text.find('\n').unwrap() as CFIndex;
        let (_, laid, _) = lay_case(text, EllipsizeMode::Tail, 1, 60.0, None);
        assert_runs_within(&laid, 0, 0, seg_end, true);
    }

    #[test]
    fn clip_at_hard_break_draws_only_first_paragraph() {
        for direction in [None, Some(false), Some(true)] {
            let (engine, laid, _) =
                lay_case("First\nSecond", EllipsizeMode::Clip, 1, 200.0, direction);
            assert_eq!(engine.lines(&laid).len(), 1);
            assert_runs_within(&laid, 0, 0, 5, false);
            let mut rects = Vec::new();
            engine.range_rects(&laid, 6..12, &mut rects);
            assert!(
                rects.is_empty(),
                "hidden paragraph selection rects: {rects:?}"
            );
        }
    }

    #[test]
    fn number_of_lines_two_with_hard_break_after_second_line() {
        let text = "Line one two three\nSecond para here\nThird para";
        let first_nl = text.find('\n').unwrap() as CFIndex;
        let (engine, laid, h) = lay_case(text, EllipsizeMode::Tail, 2, 120.0, None);
        assert!((h - 40.0).abs() < 0.1, "measured height {h}");
        assert_eq!(engine.lines(&laid).len(), 2);
        assert_runs_within(&laid, 0, 0, first_nl, false);
        // Line 2 is "three\n": only `three` (up to first_nl) may be drawn on it.
        assert_runs_within(&laid, 1, 13, first_nl, true);
    }

    #[test]
    fn trailing_newline_draws_first_line_without_ellipsis() {
        for mode in [EllipsizeMode::Tail, EllipsizeMode::Clip] {
            let (engine, laid, h) = lay_case("First\n", mode, 1, 200.0, None);
            assert!((h - 20.0).abs() < 0.1, "measured height {h} for {mode:?}");
            assert_eq!(engine.lines(&laid).len(), 1);
            assert_runs_within(&laid, 0, 0, 6, false);
            let core = laid.downcast::<CoreTextLayout>().unwrap();
            let runs = non_token_runs(&core.lines[0].line);
            let max_b = runs
                .iter()
                .map(|r| r.location + r.length)
                .max()
                .unwrap_or(0);
            assert!(max_b >= 5, "First fully drawn: {runs:?}");
        }
    }

    #[test]
    fn rtl_hard_break_clamps_tail_and_clip() {
        // "שלום" is 4 UTF-16 units, `\n` at 4.
        for direction in [None, Some(true)] {
            for (mode, token) in [(EllipsizeMode::Tail, true), (EllipsizeMode::Clip, false)] {
                for width in [200.0, 26.0] {
                    let (engine, laid, _) =
                        lay_case("שלום\nעולם ארוך יותר", mode, 1, width, direction);
                    assert_eq!(engine.lines(&laid).len(), 1);
                    assert_runs_within(&laid, 0, 0, 4, token);
                    let mut rects = Vec::new();
                    engine.range_rects(&laid, 5..15, &mut rects);
                    assert!(rects.is_empty(), "second RTL paragraph selected: {rects:?}");
                }
            }
        }
    }

    #[test]
    fn hit_caret_and_selection_offsets_stay_valid_on_clamped_line() {
        for (text, mode, width, visible_end) in [
            ("First\nSecond", EllipsizeMode::Tail, 200.0, 4i64),
            ("First\nSecond", EllipsizeMode::Tail, 34.0, 2i64),
            ("First\nSecond", EllipsizeMode::Clip, 200.0, 4i64),
        ] {
            let (engine, laid, _) = lay_case(text, mode, 1, width, None);
            let len = text.encode_utf16().count() as u32;
            let core = laid.downcast::<CoreTextLayout>().unwrap();
            let line_y = 20.0 - core.lines[0].origin.y as f32 - 8.0;
            for x in [
                0.0,
                5.0,
                15.0,
                25.0,
                40.0,
                width - 5.0,
                width - 0.5,
                width + 5.0,
            ] {
                let pos = engine.hit_test(
                    &laid,
                    Point {
                        x: Points(x),
                        y: Points(line_y.max(1.0)),
                    },
                );
                assert!(
                    pos.offset <= len,
                    "hit_test offset {} > len {len}",
                    pos.offset
                );
            }
            let mut xs = Vec::new();
            for off in 0..=len {
                let r = engine
                    .caret_rect(&laid, TextPosition::new(off, Affinity::Downstream))
                    .unwrap_or_else(|| panic!("no caret at {off}"));
                assert!(r.origin.x.0.is_finite() && r.size.height.0.is_finite());
                if (off as i64) <= visible_end {
                    xs.push(r.origin.x.0);
                }
            }
            for w in xs.windows(2) {
                assert!(
                    w[0] < w[1] + 0.01,
                    "carets not ordered along visible prefix: {xs:?}"
                );
            }
            assert!(
                xs[visible_end as usize] > xs[0],
                "visible caret span collapsed: {xs:?}"
            );
            let mut rects = Vec::new();
            engine.range_rects(&laid, 0..5, &mut rects);
            assert!(!rects.is_empty(), "selection of visible line text empty");
            for r in &rects {
                assert!(
                    r.origin.x.0 >= -1.0 && r.origin.x.0 + r.size.width.0 <= width + 2.0,
                    "selection rect out of box: {r:?}"
                );
            }
            let _ = core;
        }
    }

    #[test]
    fn soft_wrap_without_hard_break_matches_original_fill() {
        // English and Chinese paragraphs with none after them: 1 and 2 lines.
        for text in [
            "The quick brown fox jumps over the lazy dog and runs far",
            "A break at the end of the text starts no paragraph to hide\n",
            "中文文本没有硬换行，只是一段普通的软折行内容，用来核对截断宽度",
        ] {
            for max_lines in [1, 2] {
                for width in [60.0f32, 110.0] {
                    let (engine, laid, _) =
                        lay_case(text, EllipsizeMode::Tail, max_lines, width, None);
                    let core = laid.downcast::<CoreTextLayout>().unwrap();
                    let lines = engine.lines(&laid);
                    assert!(!lines.is_empty());
                    // Every drawn non-token run is identical to running the
                    // original whole-remainder line through CoreText's cut.
                    let mut t = AttributedText {
                        max_lines,
                        ellipsize: EllipsizeMode::Tail,
                        ..Default::default()
                    };
                    t.push(
                        text,
                        ResolvedTextStyle {
                            font_size: Points(16.0),
                            line_height: Points(20.0),
                            ..Default::default()
                        },
                    );
                    let p = engine.prepare(&t);
                    let last = core.lines.last().unwrap();
                    let ts = p.typesetter();
                    let lstart = last.range.location;
                    // SAFETY: valid line and range.
                    let rest = unsafe {
                        ts.line(CFRange {
                            location: lstart,
                            length: p.length - lstart,
                        })
                    };
                    let token = unsafe { ellipsis_token(&p.string, lstart) };
                    // SAFETY: valid line.
                    let expected = unsafe {
                        rest.truncated_line(width as f64, CTLineTruncationType::End, Some(&token))
                    };
                    let got_runs: Vec<(i64, i64)> = non_token_runs(&last.line)
                        .iter()
                        .map(|r| (r.location as i64, (r.location + r.length) as i64))
                        .collect();
                    let exp_runs: Vec<(i64, i64)> = expected
                        .as_ref()
                        .map(|l| {
                            non_token_runs(l)
                                .iter()
                                .map(|r| (r.location as i64, (r.location + r.length) as i64))
                                .collect()
                        })
                        .unwrap_or_default();
                    assert_eq!(
                        got_runs, exp_runs,
                        "original path changed for {text:?} lines={max_lines} w={width}"
                    );
                    let _ = (ts, core);
                }
            }
        }
        // `The quick brown fox…` must fill the line rather than leaving a gap.
        let (_, laid, _) = lay_case(
            "The quick brown fox jumps over",
            EllipsizeMode::Tail,
            1,
            80.0,
            None,
        );
        let lines = engine_lines_width(&laid);
        assert!(
            lines[0].1 <= 80.5 && lines[0].1 > 50.0,
            "line width should fill box: {lines:?}"
        );
    }

    fn engine_lines_width(laid: &TextLayout) -> Vec<(f32, f32)> {
        let core = laid.downcast::<CoreTextLayout>().unwrap();
        core.lines
            .iter()
            .map(|l| {
                // SAFETY: valid line.
                let w = unsafe {
                    l.line.typographic_bounds(
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                };
                (l.origin.x as f32, w as f32)
            })
            .collect()
    }

    #[test]
    fn space_before_hard_break_is_not_drawn_before_ellipsis() {
        let (_, laid, _) = lay_case("First \nSecond", EllipsizeMode::Tail, 1, 200.0, None);
        assert_runs_within(&laid, 0, 0, 5, true);
        let core = laid.downcast::<CoreTextLayout>().unwrap();
        let runs = non_token_runs(&core.lines[0].line);
        let max_b = runs
            .iter()
            .map(|r| r.location + r.length)
            .max()
            .unwrap_or(0);
        assert_eq!(max_b, 5, "trailing space before break excluded: {runs:?}");
    }

    #[test]
    fn empty_second_line_draws_bare_ellipsis_like_browser() {
        let (engine, laid, h) = lay_case("First\n\nThird", EllipsizeMode::Tail, 2, 200.0, None);
        assert!((h - 40.0).abs() < 0.1, "2-line measured height {h}");
        assert_eq!(engine.lines(&laid).len(), 2);
        assert_runs_within(&laid, 0, 0, 6, false);
        // Line 2 is empty (`\n`): draws only `…` with no non-token characters.
        assert_runs_within(&laid, 1, 6, 6, true);
        let core = laid.downcast::<CoreTextLayout>().unwrap();
        assert!(non_token_runs(&core.lines[1].line).is_empty());
    }
}
