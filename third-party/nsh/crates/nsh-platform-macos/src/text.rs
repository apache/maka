//! CoreText text engine: typesets on the engine thread, draws on the main
//! thread from finished `CTLine`s, so every text is laid out once.

use std::{
    cell::RefCell,
    ffi::c_void,
    ops::Range,
    ptr::NonNull,
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use nsh_core::{
    Affinity, AttributedText, Bounds, Color, EllipsizeMode, FamilyName, FontFamily, FontSmoothing,
    Point, Points, PrepareRequest, ResolvedTextStyle, Size, TextAlign, TextEngine, TextLayout,
    TextPosition,
};
use nsh_platform_apple::{
    core_text::{
        DeviceScale, TruncationGrowthCache, background_key, clamped_last_line,
        cuts_before_paragraph, decoration_key, ellipsis_key, ellipsis_reaching_past,
        ellipsis_token, ends_paragraph, fixed_line_tops, flush_factor, is_near_natural_line_height,
        line_ends_paragraph, line_metrics, line_underlines, measure_last_line_deficit,
        placed_line_ascent, reaches_past, run_visual_span, segment_content_end, slant_fallbacks,
        starts_rtl, strikethrough_key, stroke_decoration, stroke_underline, strut_baseline,
        styled_face, trimmed_line_width, truncated_line_growth, underline_key,
    },
    generations::Generations,
};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSFont, NSFontWeight, NSFontWeightBlack, NSFontWeightBold, NSFontWeightHeavy,
    NSFontWeightLight, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
    NSFontWeightThin, NSFontWeightUltraLight,
};
use objc2_core_foundation::{
    CFArray, CFAttributedString, CFBoolean, CFDictionary, CFIndex, CFMutableAttributedString,
    CFNumber, CFRange, CFRetained, CFString, CFType, CFURL, CGFloat, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGColor, CGContext, CGMutablePath, CGPath};
use objc2_core_text::{
    CTFont, CTFontDescriptor, CTFontManagerRegisterFontsForURL, CTFontManagerScope, CTFrame,
    CTFramesetter, CTLine, CTLineBoundsOptions, CTLineTruncationType, CTParagraphStyle,
    CTParagraphStyleSetting, CTParagraphStyleSpecifier, CTRun, CTRunDelegate,
    CTRunDelegateCallbacks, CTRunStatus, CTTextAlignment, CTTypesetter, CTWritingDirection,
    kCTBaselineOffsetAttributeName, kCTFontAttributeName, kCTFontCascadeListAttribute,
    kCTFontFamilyNameAttribute, kCTFontFeatureSettingsAttribute, kCTFontOpenTypeFeatureTag,
    kCTFontOpenTypeFeatureValue, kCTFontTraitsAttribute, kCTFontWeightTrait,
    kCTForegroundColorFromContextAttributeName, kCTKernAttributeName, kCTLanguageAttributeName,
    kCTParagraphStyleAttributeName, kCTRunDelegateAttributeName, kCTRunDelegateCurrentVersion,
};
use objc2_quartz_core::CAShapeLayer;

mod raster;

#[cfg(test)]
pub(crate) use raster::prerender;
pub(crate) use raster::{
    Painting, Raster, Rasters, State as RasterState, UNIT as UNIT_RECT, compact as compact_rasters,
    prerender_into, trim_idle as trim_raster_pool,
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
///
/// Behind a lock: the threads of [`TextEngine::prepare_batch`] share it. Held
/// for one lookup, or for the making of one font, which the other threads
/// would make too.
#[derive(Default)]
struct FontCache {
    fonts: Mutex<Generations<FontKey, CFRetained<CTFont>, 64>>,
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
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(Self::key(style), || make_font(style))
    }

    fn clear(&self) {
        self.fonts.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Fonts registered in the process so far ([`fonts_registered`]).
static FONTS_REGISTERED: AtomicU32 = AtomicU32::new(0);

/// Changes whenever the app registers a font: a family may resolve to
/// another font from then on, so fonts and lines made from family names
/// before (the canvas's, which draws on another thread than the engine
/// that registers) are made again.
pub(crate) fn fonts_registered() -> u32 {
    FONTS_REGISTERED.load(Ordering::Relaxed)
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

/// The font of `style` as a `NSFont` (toll-free bridged with `CTFont`), for
/// AppKit text views such as inputs.
pub(crate) fn ns_font(style: &ResolvedTextStyle) -> Retained<NSFont> {
    let font = make_font(style);
    let ptr = CFRetained::into_raw(font).as_ptr().cast::<NSFont>();
    // SAFETY: toll-free bridging; ownership of the +1 reference moves over.
    unsafe { Retained::from_raw(ptr).expect("non-null font") }
}

/// A CSS generic family (`font-mono`, `font-serif`): the system font or
/// one of its designs.
fn generic_font(family: FamilyName<'_>, size: CGFloat, weight: u16) -> CFRetained<CTFont> {
    use objc2_app_kit::{
        NSFontDescriptorSystemDesign, NSFontDescriptorSystemDesignRounded,
        NSFontDescriptorSystemDesignSerif,
    };
    let design: &NSFontDescriptorSystemDesign = match family {
        FamilyName::Monospace => {
            return bridge(NSFont::monospacedSystemFontOfSize_weight(
                size,
                font_weight(weight),
            ));
        }
        // SAFETY: immutable AppKit constants.
        FamilyName::Serif => unsafe { NSFontDescriptorSystemDesignSerif },
        FamilyName::Rounded => unsafe { NSFontDescriptorSystemDesignRounded },
        _ => return system_font(size, weight),
    };
    let base = NSFont::systemFontOfSize_weight(size, font_weight(weight));
    let descriptor = base.fontDescriptor();
    let font = descriptor
        .fontDescriptorWithDesign(design)
        .and_then(|d| NSFont::fontWithDescriptor_size(&d, size))
        .unwrap_or(base);
    bridge(font)
}

/// A `NSFont` as the `CTFont` it is (toll-free bridged).
fn bridge(font: Retained<NSFont>) -> CFRetained<CTFont> {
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

/// The system font as a `CTFont`. `NSFont` is toll-free bridged with
/// `CTFont`, and the AppKit constructor is the supported way to get the
/// system font at an arbitrary weight.
fn system_font(size: CGFloat, weight: u16) -> CFRetained<CTFont> {
    let font: Retained<NSFont> = NSFont::systemFontOfSize_weight(size, font_weight(weight));
    let ptr = Retained::into_raw(font).cast::<CTFont>();
    // SAFETY: toll-free bridging; ownership of the +1 reference moves over.
    unsafe { CFRetained::from_raw(NonNull::new(ptr).expect("non-null font")) }
}

fn font_weight(weight: u16) -> NSFontWeight {
    // SAFETY: AppKit's font weight constants are immutable statics.
    unsafe {
        match weight {
            0..=149 => NSFontWeightUltraLight,
            150..=249 => NSFontWeightThin,
            250..=349 => NSFontWeightLight,
            350..=449 => NSFontWeightRegular,
            450..=549 => NSFontWeightMedium,
            550..=649 => NSFontWeightSemibold,
            650..=749 => NSFontWeightBold,
            750..=849 => NSFontWeightHeavy,
            _ => NSFontWeightBlack,
        }
    }
}

/// `color` for CoreGraphics. The last few of each thread are kept: a frame
/// draws many texts in few colors, and making one asks its color space
/// about its profile every time.
pub(crate) fn cg_color(color: Color) -> CFRetained<CGColor> {
    const KEPT: usize = 16;
    thread_local! {
        /// Oldest first.
        static COLORS: RefCell<Vec<(Color, CFRetained<CGColor>)>> =
            const { RefCell::new(Vec::new()) };
    }
    COLORS.with_borrow_mut(|kept| {
        if let Some((_, made)) = kept.iter().find(|(c, _)| *c == color) {
            return made.clone();
        }
        let (r, g, b, a) = color.to_f64();
        let made = CGColor::new_srgb(r, g, b, a);
        if kept.len() == KEPT {
            kept.remove(0);
        }
        kept.push((color, made.clone()));
        made
    })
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
    /// Held while the framesetter works: the engine may measure a text at
    /// a new width while the main thread lays it out at the old one
    /// ([`CoreTextLayout`]), and a framesetter is not documented safe for
    /// that. Uncontended but for that text, for the time of one layout.
    /// It keeps the frame the last measure typeset, which laying the text
    /// out in the box it measured takes instead of typesetting it again,
    /// along with any cached truncation growth.
    typesetting: std::sync::Arc<std::sync::Mutex<Typesetting>>,
    string: CFRetained<CFMutableAttributedString>,
    /// String length in UTF-16 units.
    length: CFIndex,
    max_lines: u32,
    ellipsize: EllipsizeMode,
    align: TextAlign,
    /// The block is laid out right to left (`AttributedText::rtl`).
    rtl: bool,
    /// `writingDirection` (`AttributedText::writing_direction`): right to
    /// left, left to right, or from the content (`None`).
    writing_direction: Option<bool>,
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
    /// `textIndent` of each paragraph's first line (0: none).
    indent: CGFloat,
    /// Every line starts at the left edge whatever the box's width: left
    /// aligned, left to right, with no right-to-left character to start a
    /// right-to-left paragraph.
    flush_left: bool,
    /// Whether the text has at most one non-italic span and no attachments,
    /// making [`TruncationGrowthCache`] valid across widths.
    uniform_style: bool,
    /// How far its underlines reach below a baseline (0: none), which its
    /// view's content draws below its frame ([`underline_overflow`]).
    underline_reach: CGFloat,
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
    /// Whether the measured frame fit on a single line (widening the box
    /// cannot unwrap additional lines).
    single_line: bool,
}

// SAFETY: an immutable frame, only read, under the `typesetting` lock.
unsafe impl Send for Measured {}

// SAFETY: a text's typesetting state is made on a thread of
// `prepare_batch`, which hands it to the engine thread (the one that joins
// it) and does not touch it again. The string is not mutated after
// `attributed_string` returns, every use of the framesetter is under the
// text's `typesetting` lock, and CoreText and CoreFoundation objects may be
// retained, released and read on any thread.
unsafe impl Send for Prepared {}

impl Measured {
    /// Whether laying the text out `width` wide and `height` tall breaks
    /// and places its lines as this frame did: as wide (or, for lines
    /// that all start at the left edge, at least as wide as its widest
    /// line and either no wider than it was measured or a single line), and
    /// tall enough for all of them.
    fn fits(&self, width: CGFloat, height: CGFloat, flush_left: bool) -> bool {
        let same_lines = width == self.width
            || (flush_left
                && self.size.width <= width
                && (width <= self.width || self.single_line));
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
    /// How many of its last characters (UTF-16 units) are a hard line break
    /// (`\n`, `\r\n`, ...): the caret goes before them, never after.
    pub(crate) break_len: CFIndex,
    /// End of the source a truncated line can display, including its suffix.
    hit_end: CFIndex,
}

/// A text's final layout, made when first read: drawing it, or anything
/// asking about its lines. Text the core lays out and nothing shows (the
/// rest of a long page, at every width of a window's resize) is never
/// typeset twice. Texts with attachments are made at once: their
/// placeholders' places go back to the core.
pub(crate) struct CoreTextLayout {
    laid: std::sync::OnceLock<LaidLines>,
    /// What typesets the lines, until they are made: the framesetter,
    /// string and measuring frame it shares with the core's [`Prepared`].
    /// Taken then, so that a layout the core and views keep holds only its
    /// lines: the core releases its [`Prepared`] once a text is laid out,
    /// which frees the typesetting only once this lets it go too.
    source: std::sync::Mutex<Option<Prepared>>,
    line_height: CGFloat,
    size: Size<Points>,
    /// Intrinsic tight ink size when every line starts flush left and fits the
    /// measured frame (computed in O(1) from `Prepared::typesetting` without
    /// forcing `lay_out`). Used by off-thread rasterization to pack only the
    /// painted region of wide flex-stretched text views.
    tight: Option<CGSize>,
    /// [`Prepared::underline_reach`].
    underline_reach: CGFloat,
}

impl CoreTextLayout {
    /// Tight ink size from the top-left of the content box when known without
    /// forcing layout, or `None` when the full view box must be painted.
    pub(super) fn tight_size(&self) -> Option<CGSize> {
        self.tight
    }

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
}

impl std::ops::Deref for CoreTextLayout {
    type Target = LaidLines;

    fn deref(&self) -> &LaidLines {
        self.laid.get_or_init(|| {
            let mut source = self.source.lock().unwrap_or_else(|e| e.into_inner());
            // Only the first read lays the text out (`OnceLock`), and the
            // source goes only once that has succeeded: a read after a
            // panicking one still finds it.
            let prepared = source.as_ref().expect("a layout's source until it is laid");
            let laid = lay_out(prepared, self.size);
            *source = None;
            laid
        })
    }
}

/// Finished lines, drawn by [`draw`] on the main thread.
pub(crate) struct LaidLines {
    pub(crate) lines: Vec<LaidLine>,
    /// The box's height (lines are placed y up from its bottom).
    pub(crate) height: CGFloat,
    /// Some run carries a decoration line ([`draw_decorations`]).
    pub(crate) strikethrough: bool,
    /// Top left of each attachment's placeholder (y down), if shown.
    attachments: Vec<Option<(f32, f32)>>,
}

// SAFETY: lines are immutable once created, and CoreText objects are
// thread-safe; they are created on the engine thread and only read (drawn)
// on the main thread. The source is read by the one thread that lays the
// lines out, under its lock, and typesets under the text's `typesetting`
// lock like the engine's own measures; releasing its CoreFoundation
// objects on whichever thread that is is thread-safe.
unsafe impl Send for CoreTextLayout {}
// SAFETY: see `Send`.
unsafe impl Sync for CoreTextLayout {}

/// [`TextEngine`] backed by CoreText.
#[derive(Default)]
pub struct CoreTextEngine {
    fonts: FontCache,
    paragraphs: ParagraphStyles,
    /// The screen the texts are laid out for.
    scale: DeviceScale,
}

// SAFETY: both caches are behind `Mutex`es, and what they hold (fonts and
// paragraph styles) are immutable CoreText objects, which CoreText allows
// any thread to use. That is what lets `prepare_batch` share the engine
// between its threads, each of which only reads it through those locks.
unsafe impl Sync for CoreTextEngine {}

/// The most threads [`TextEngine::prepare_batch`] prepares texts on: past
/// a few, the locks on the caches and CoreText's own locks take back what
/// another thread gives.
const PREPARE_THREADS: usize = 4;
/// The fewest texts a batch has before [`TextEngine::prepare_batch`] uses
/// threads at all, and the fewest a thread is given: below these a thread
/// costs more than it saves.
const PREPARE_BATCH_MIN: usize = 32;
const PREPARE_MIN_PER_THREAD: usize = 8;

/// Prepares `texts` one after another on this thread.
fn prepare_each(engine: &CoreTextEngine, texts: &[PrepareRequest<'_>]) -> Vec<Prepared> {
    texts
        .iter()
        .map(|t| engine.prepare_with(t.text, t.alignments, t.options))
        .collect()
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
    /// A span's baseline shift (`ResolvedTextStyle::baseline_shift`,
    /// `kCTBaselineOffsetAttributeName`) moves its extent as it moves an
    /// attachment's.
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
            let shift = span.style.baseline_shift.0 as CGFloat;
            let (ascent, descent) = ((ascent + shift).max(0.0), (descent - shift).max(0.0));
            // A shifted run counts as an attachment does: its line holds
            // it wherever it reaches.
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
        let paragraph = self.paragraphs.get(paragraph_key(
            text,
            tallest,
            indent.map_or(0.0, |indent| indent.0 as CGFloat),
        ));
        // No colors: [`draw`] takes them from the text it draws, so a text
        // that only changes its colors keeps this typesetting
        // (`TextEngine::draws_colors_from_text`).
        let yes: &CFType = CFBoolean::new(true).as_ref();
        set(
            CFRange {
                location: 0,
                length,
            },
            // SAFETY: an immutable CoreText constant.
            unsafe { kCTForegroundColorFromContextAttributeName },
            yes,
        );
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
            let custom = style.decoration_style != nsh_core::DecorationStyle::Solid
                || style.decoration_thickness.is_some()
                || style.underline_offset.is_some();
            if custom && !style.decoration.is_none() {
                let code = decoration_code(style.decoration_style);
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
                set(range, underline_key(), yes);
            }
            if style.decoration.line_through {
                set(range, strikethrough_key(), yes);
            }
            if let Some(b) = style.background {
                let node = CFNumber::new_i64(b.node as i64);
                set(range, background_key(), node.as_ref());
            }
        }
        // Attachments: their placeholders take the attachment's width and
        // its extent around the baseline (`verticalAlign`), and draw
        // nothing ([`draw`] skips their runs).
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

/// The paragraph settings of a text: its alignment, writing direction and
/// fixed line height bounds. The key of [`ParagraphStyles`].
type ParagraphKey = (u8, i8, u64, u64, u64);

/// `tallest`: the height a line holding an attachment needs (see
/// `CoreTextEngine::tallest_attachment_line`); lines may grow up to it.
fn paragraph_key(text: &AttributedText, tallest: CGFloat, indent: CGFloat) -> ParagraphKey {
    let alignment = match text.align {
        // React Native: the right side in right-to-left layouts.
        TextAlign::Auto if text.rtl => CTTextAlignment::Right,
        TextAlign::Auto => CTTextAlignment::Natural,
        TextAlign::Left => CTTextAlignment::Left,
        TextAlign::Center => CTTextAlignment::Center,
        TextAlign::Right => CTTextAlignment::Right,
        TextAlign::Justify => CTTextAlignment::Justified,
    };
    // `writingDirection`; natural (from the content) by default.
    let direction = match text.writing_direction {
        None => CTWritingDirection::Natural,
        Some(false) => CTWritingDirection::LeftToRight,
        Some(true) => CTWritingDirection::RightToLeft,
    };
    let line_height = line_height(text);
    (
        alignment.0,
        direction.0,
        line_height.to_bits(),
        line_height.max(tallest).to_bits(),
        indent.to_bits(),
    )
}

fn paragraph_style(key: ParagraphKey) -> CFRetained<CTParagraphStyle> {
    let alignment = CTTextAlignment(key.0);
    let direction = CTWritingDirection(key.1);
    let line_height = CGFloat::from_bits(key.2);
    let max_line_height = CGFloat::from_bits(key.3);
    let indent = CGFloat::from_bits(key.4);
    let setting = |spec, value: *const c_void, size| CTParagraphStyleSetting {
        spec,
        valueSize: size,
        value: NonNull::new(value.cast_mut()).expect("non-null setting"),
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
    if indent != 0.0 {
        settings.push(setting(
            CTParagraphStyleSpecifier::FirstLineHeadIndent,
            (&raw const indent).cast(),
            size_of::<CGFloat>(),
        ));
    }
    // SAFETY: every setting points at a live value of the declared size.
    unsafe { CTParagraphStyle::new(settings.as_ptr(), settings.len()) }
}

/// Paragraph styles by their settings, shared by the texts that have them.
/// Each attributed string retains its own, and a new one copies CoreText's
/// default tab stops: about a kilobyte per text a page keeps. Immutable,
/// so texts on any thread may share one. Bounded and locked like
/// [`FontCache`].
#[derive(Default)]
struct ParagraphStyles {
    styles: Mutex<Generations<ParagraphKey, CFRetained<CTParagraphStyle>, 64>>,
}

impl ParagraphStyles {
    fn get(&self, key: ParagraphKey) -> CFRetained<CTParagraphStyle> {
        self.styles
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(key, || paragraph_style(key))
    }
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

    /// [`Self::frame_size`] of a text with a line limit that is so short
    /// for its box that it likely fits one line (a cell of a table), when
    /// all of it is within the limit: its frame tells that itself, where
    /// finding the limit's last line first breaks the same lines twice.
    /// `None` when the text may be cut, for the caller to find out.
    fn frame_of_label(&self, width: CGFloat) -> Option<(CFRetained<CTFrame>, CGSize)> {
        /// About as wide as a character gets in most fonts, in ems. A guess
        /// too low costs a frame, not a wrong size.
        const CHARACTER: CGFloat = 0.65;
        // The limit's last line is found without the indent.
        if self.max_lines == 0
            || self.indent != 0.0
            || self.length as CGFloat * self.strut_size * CHARACTER > width
        {
            return None;
        }
        // SAFETY: `frame` is a live `CTFrame`.
        self.frame_size(width)
            .filter(|(frame, _)| unsafe { frame.lines().count() <= self.max_lines as CFIndex })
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

    /// The paragraph holding `at` (UTF-16; [`paragraph_around`]) and
    /// whether it runs right to left as CoreText typesets it: its
    /// `writingDirection`, else its content's ([`natural_rtl`]). Reads
    /// only that paragraph's characters.
    fn paragraph(&self, at: CFIndex) -> (Range<CFIndex>, bool) {
        let attributed: &CFAttributedString = &self.string;
        let Some(string) = attributed.string() else {
            return (at..at, self.writing_direction.unwrap_or(false));
        };
        // SAFETY: `paragraph_around` and the paragraph it finds read
        // indices below `self.length`, the string's length.
        let unit = |i: CFIndex| unsafe { string.character_at_index(i) };
        let paragraph = paragraph_around(unit, self.length, at);
        let rtl = self
            .writing_direction
            .unwrap_or_else(|| natural_rtl(paragraph.clone().map(unit)));
        (paragraph, rtl)
    }
}

/// The paragraph of a text `len` UTF-16 units long, read a unit at a time
/// by `unit`, that holds `at`: from after the paragraph separator before
/// it to the next separator (not included) or the text's end.
fn paragraph_around(unit: impl Fn(CFIndex) -> u16, len: CFIndex, at: CFIndex) -> Range<CFIndex> {
    let at = at.clamp(0, len);
    let mut start = at;
    while start > 0 && !ends_paragraph(unit(start - 1)) {
        start -= 1;
    }
    let mut end = at;
    while end < len && !ends_paragraph(unit(end)) {
        end += 1;
    }
    start..end
}

/// Whether a paragraph (its UTF-16 `units`) runs right to left by its
/// content, as CoreText resolves a natural writing direction: as its first
/// strong character outside isolates (UAX #9 rules P2 and P3), left to
/// right when it has none (P3; the Linux backend takes the block's
/// direction there instead).
fn natural_rtl(units: impl IntoIterator<Item = u16>) -> bool {
    use unicode_bidi::BidiClass::{AL, B, FSI, L, LRI, PDI, R, RLI};
    let mut isolates = 0u32;
    for c in char::decode_utf16(units) {
        // An unpaired surrogate is no strong character.
        let Ok(c) = c else { continue };
        match unicode_bidi::bidi_class(c) {
            LRI | RLI | FSI => isolates += 1,
            PDI => isolates = isolates.saturating_sub(1),
            L if isolates == 0 => return false,
            R | AL if isolates == 0 => return true,
            B => break,
            _ => {}
        }
    }
    false
}

/// Where the characters `paragraph` of `line` start, from the line's
/// origin: the right edge of their runs for a right-to-left paragraph,
/// the left edge otherwise; `None` when none of them is in the line. A
/// clipped line holds the rest of the text, the paragraphs after its own
/// too, and reordering them need not put its own at either end of the
/// line.
fn paragraph_start_x(line: &CTLine, paragraph: Range<CFIndex>, rtl: bool) -> Option<CGFloat> {
    let mut edges: Option<(CGFloat, CGFloat)> = None;
    // SAFETY: the line's own run array (of CTRuns).
    let runs = unsafe { line.glyph_runs() };
    for i in 0..runs.count() {
        // SAFETY: an index within the array.
        let run = unsafe { &*runs.value_at_index(i).cast::<CTRun>() };
        // SAFETY: a valid run.
        let (range, glyphs) = unsafe { (run.string_range(), run.glyph_count()) };
        if glyphs <= 0
            || range.location >= paragraph.end
            || range.location + range.length <= paragraph.start
        {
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
        let (left, right) = (origin.x, origin.x + width);
        edges = Some(edges.map_or((left, right), |(l, r)| (l.min(left), r.max(right))));
    }
    edges.map(|(left, right)| if rtl { right } else { left })
}

/// The x of a cut last line (ellipsized or clipped) `line_width` wide in a
/// box `width` wide, `flushed` where its alignment puts it when it fits
/// (CoreText's pen offset for its [`flush_factor`]). A line wider than the
/// box starts at its paragraph's start edge and overflows the end,
/// whatever the alignment (CSS Text: an overflowing line is start
/// aligned), so the beginning of the text stays in view: `start`, where
/// the paragraph starts in the line ([`paragraph_start_x`]; the line's own
/// start edge when `None`), goes to the box's right edge for a
/// right-to-left paragraph and to its left edge otherwise.
fn cut_line_x(
    flushed: CGFloat,
    line_width: CGFloat,
    start: Option<CGFloat>,
    width: CGFloat,
    paragraph_rtl: bool,
) -> CGFloat {
    if line_width <= width {
        flushed.max(0.0)
    } else if paragraph_rtl {
        width - start.unwrap_or(line_width)
    } else {
        -start.unwrap_or(0.0)
    }
}

/// The prepared text with an optional first-line indent.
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
    // The framesetter typesets with this typesetter. One made from the
    // string shapes it for itself and again for the typesetter it hands
    // out ([`Prepared::typesetter`], which `numberOfLines` and truncation
    // ask for): a label whose value changes shaped every value twice.
    // SAFETY: a valid attributed string; a valid typesetter.
    let framesetter = unsafe {
        CTFramesetter::with_typesetter(&CTTypesetter::with_attributed_string(attributed))
    };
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
        typesetting: Default::default(),
        length: text.text.encode_utf16().count() as CFIndex,
        string,
        max_lines: text.max_lines,
        ellipsize: text.ellipsize,
        align: text.align,
        rtl: text.rtl,
        writing_direction: text.writing_direction,
        line_height: lh,
        max_line_height,
        may_undermeasure_last_line,
        compresses_punctuation: text.text.chars().any(is_cjk_punctuation),
        strut_size: strut_style.font_size.0 as CGFloat,
        strut_up,
        strut_shift,
        attachments,
        indent: indent.map_or(0.0, |indent| indent.0 as CGFloat),
        flush_left: matches!(text.align, TextAlign::Auto | TextAlign::Left)
            && !text.rtl
            && text.writing_direction != Some(true)
            && !text.text.chars().any(starts_rtl),
        uniform_style: text.spans.len() <= 1
            && !text.spans.iter().any(|s| s.style.italic)
            && text.attachments.is_empty(),
        underline_reach: underline_reach(engine, text),
    }
}

/// How far the underlines of `text` reach below a baseline (0 without
/// any), in each span's font (`core_text::underline_reach`), lower by a
/// span's downward `verticalAlign`. A run in a fallback font (CJK in a
/// Latin span) puts its line at most a point or two lower, within the
/// slack this leaves: a frame's bottom is a line's descent below its last
/// baseline, not at it.
fn underline_reach(engine: &CoreTextEngine, text: &AttributedText) -> CGFloat {
    // Neighbors share one line at the lowest of their positions in the
    // thickest of their thicknesses (`line_underlines`): the lowest top
    // and the thickest line, of any of them, bound it.
    let (mut top, mut thickest) = (CGFloat::MIN, 0.0 as CGFloat);
    for span in text.spans.iter().filter(|s| s.style.decoration.underline) {
        let style = &span.style;
        let font = engine.fonts.get(style);
        let mut u = nsh_platform_apple::core_text::run_underline(
            &font,
            decoration_code(style.decoration_style),
            style.decoration_thickness.map_or(0.0, |t| t.0 as CGFloat),
            style
                .underline_offset
                .map_or(CGFloat::NAN, |o| o.0 as CGFloat),
        );
        u.shift = style.baseline_shift.0 as CGFloat;
        top = top.max(u.reach() - u.thickness);
        thickest = thickest.max(u.thickness);
    }
    if thickest == 0.0 {
        return 0.0;
    }
    top + thickest
}

/// A decoration style as the text engine encodes it (`decoration_key`).
fn decoration_code(style: nsh_core::DecorationStyle) -> i32 {
    match style {
        nsh_core::DecorationStyle::Solid => 0,
        nsh_core::DecorationStyle::Double => 1,
        nsh_core::DecorationStyle::Dotted => 2,
        nsh_core::DecorationStyle::Dashed => 3,
        nsh_core::DecorationStyle::Wavy => 4,
    }
}

/// How far below the bottom of its frame the content of a text view may
/// draw (points; 0 without underlines): an underline can reach under the
/// line's descent (a thick or offset one, or a font's low position), and
/// so under the frame of a box sized to its text. Its content
/// layer is this much taller than the view, as a browser draws decorations
/// outside the box (`overflow: hidden` still cuts them); layout is
/// unchanged.
pub(crate) fn underline_overflow(layout: &nsh_core::TextLayout) -> CGFloat {
    layout
        .downcast::<CoreTextLayout>()
        .map_or(0.0, |l| l.underline_reach.ceil())
}

impl TextEngine for CoreTextEngine {
    type Prepared = Prepared;

    /// Layouts prepare their new texts in one batch ([`Self::prepare_batch`]).
    fn prepares_in_batches(&self) -> bool {
        true
    }

    /// CoreText typesets on any thread: making a text's attributed string
    /// and framesetter (which shapes it) reads nothing but the text, the
    /// fonts and the paragraph styles, both behind locks. A batch of
    /// `PREPARE_BATCH_MIN` texts or more is split into runs of at least
    /// `PREPARE_MIN_PER_THREAD` texts, one per thread (up to
    /// `PREPARE_THREADS`, and the cores available), the calling thread
    /// taking the first. Each worker runs in an autorelease pool of its own,
    /// drained as it ends, so what AppKit autoreleases there (a font it makes)
    /// does not outlive it.
    fn prepare_batch(&self, texts: &[PrepareRequest<'_>]) -> Vec<Prepared> {
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(PREPARE_THREADS)
            .min(texts.len() / PREPARE_MIN_PER_THREAD);
        if texts.len() < PREPARE_BATCH_MIN || threads <= 1 {
            return prepare_each(self, texts);
        }
        // Run `i` is from `i * len / threads` to `(i + 1) * len / threads`: each
        // has `len / threads` texts or one more, and as `threads` is at most
        // `len / PREPARE_MIN_PER_THREAD`, that is at least `PREPARE_MIN_PER_THREAD`.
        let run = |i: usize| &texts[i * texts.len() / threads..(i + 1) * texts.len() / threads];
        std::thread::scope(|scope| {
            let workers: Vec<_> = (1..threads)
                .map(|i| {
                    let chunk = run(i);
                    scope.spawn(move || objc2::rc::autoreleasepool(|_| prepare_each(self, chunk)))
                })
                .collect();
            let mut prepared = prepare_each(self, run(0));
            for worker in workers {
                match worker.join() {
                    Ok(part) => prepared.extend(part),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            prepared
        })
    }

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
        let mut typesetting = prepared
            .typesetting
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let width = max_width.map_or(CGFloat::MAX, |w| w.0 as CGFloat);
        let whole = prepared.frame_of_label(width);
        let last = (prepared.max_lines > 0 && whole.is_none())
            .then(|| prepared.last_line(prepared.max_lines, width));
        // Lines cut by `numberOfLines` are measured by CoreText alone (a
        // frame of them sets its last line apart from the rest), and laying
        // them out typesets all of the text again.
        let cut = last.as_ref().filter(|last| last.end < prepared.length);
        let range = cut.map_or(WHOLE, |last| CFRange {
            location: 0,
            length: last.end,
        });
        let measured =
            whole.or_else(|| cut.is_none().then(|| prepared.frame_size(width)).flatten());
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
                // SAFETY: `frame` is a live `CTFrame`.
                let single_line = unsafe { frame.lines().count() } <= 1;
                // The width the frame was typeset at (`frame_size` caps it).
                typesetting.measured = Some(Measured {
                    frame,
                    width: width.min(MEASURE_WIDTH),
                    size,
                    single_line,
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

    fn breaks_lines_greedily(&self) -> bool {
        true
    }

    fn draws_colors_from_text(&self) -> bool {
        // The typeset string holds no colors ([`draw`]).
        true
    }

    fn layout(&self, prepared: &Prepared, size: Size<Points>) -> TextLayout {
        let source = Prepared {
            framesetter: prepared.framesetter.clone(),
            typesetting: prepared.typesetting.clone(),
            string: prepared.string.clone(),
            length: prepared.length,
            max_lines: prepared.max_lines,
            ellipsize: prepared.ellipsize,
            align: prepared.align,
            rtl: prepared.rtl,
            writing_direction: prepared.writing_direction,
            line_height: prepared.line_height,
            max_line_height: prepared.max_line_height,
            may_undermeasure_last_line: prepared.may_undermeasure_last_line,
            compresses_punctuation: prepared.compresses_punctuation,
            strut_up: prepared.strut_up,
            strut_shift: prepared.strut_shift,
            strut_size: prepared.strut_size,
            attachments: prepared.attachments.clone(),
            indent: prepared.indent,
            flush_left: prepared.flush_left,
            uniform_style: prepared.uniform_style,
            underline_reach: prepared.underline_reach,
        };
        let tight = if prepared.flush_left {
            prepared.typesetting.lock().ok().and_then(|g| {
                g.measured
                    .as_ref()
                    .filter(|m| m.fits(size.width.0 as CGFloat, size.height.0 as CGFloat, true))
                    .map(|m| m.size)
            })
        } else {
            None
        };
        let layout = CoreTextLayout {
            laid: std::sync::OnceLock::new(),
            line_height: prepared.line_height,
            source: std::sync::Mutex::new(Some(source)),
            size,
            tight,
            underline_reach: prepared.underline_reach,
        };
        if !prepared.attachments.is_empty() {
            let _ = layout.lines.len();
        }
        TextLayout(std::sync::Arc::new(layout))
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
                l.hit_test(point.x.0 as CGFloat, point.y.0 as CGFloat)
            })
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        layout.downcast::<CoreTextLayout>()?.caret_rect(position)
    }

    fn range_rects(&self, layout: &TextLayout, range: Range<u32>, out: &mut Vec<Bounds<Points>>) {
        if let Some(l) = layout.downcast::<CoreTextLayout>() {
            l.range_rects(range, out);
        }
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
        FONTS_REGISTERED.fetch_add(1, Ordering::Relaxed);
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

/// Typesets a text at its final size ([`CoreTextLayout`]).
fn lay_out(prepared: &Prepared, size: Size<Points>) -> LaidLines {
    let mut typesetting = prepared
        .typesetting
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (width, height) = (size.width.0 as CGFloat, size.height.0 as CGFloat);
    // The frame the text measured this box with: its lines are the same,
    // a constant way further from the bottom of its taller box.
    let measured = typesetting
        .measured
        .as_ref()
        .filter(|m| m.fits(width, height, prepared.flush_left))
        .map(|m| m.frame.clone());
    // A frame this box cannot take is not kept: a text laid out holds its
    // own lines (the taken frame's, shared with it).
    if measured.is_none() {
        typesetting.measured = None;
    }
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
    // CoreText drops the first line when its metrics exceed an explicit box
    // height, even by a fraction of a point (a box rounded to device pixels
    // around a line whose ascent reaches above its measured height). Keep
    // that line at its normal top position; the view's bounds still control
    // drawing and clipping.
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
    let attributed: &CFAttributedString = &prepared.string;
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
                LaidLine {
                    line,
                    origin: origins[i as usize],
                    strut_ascent: None,
                    range,
                    break_len: break_len(attributed, range),
                    hit_end: range.location + range.length,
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
            let (paragraph, rtl) = prepared.paragraph(range.location);
            let flush = flush_factor(prepared.align, prepared.rtl, rtl);
            // SAFETY: a valid line and null out-params.
            let (flushed, line_width) = unsafe {
                (
                    truncated.pen_offset_for_flush(flush, width),
                    truncated.typographic_bounds(
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                )
            };
            let start = paragraph_start_x(&truncated, paragraph, rtl);
            last.origin.x = cut_line_x(flushed, line_width, start, width, rtl);
            let mut moved = 0.0;
            // As `measure` grew the box for it: below the line above.
            if prepared.ellipsize != EllipsizeMode::Clip {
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
            last.hit_end = prepared.length;
            last.break_len = 0;
        }
    }
    // A line made only of smaller inline spans still contains the root
    // strut. CoreText centers the line's own extent in the fixed height, so
    // move such a line down to the strut's baseline; a taller span or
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
            if placed_ascent < strut_up && !reaches_past_strut(&line.line, prepared.strut_size) {
                line.origin.y -= strut_up - placed_ascent;
                line.strut_ascent = Some(strut_up);
            } else if unexpanded {
                // CoreText took its natural-line-height fast path and left
                // `typographic_bounds` unexpanded (as a cut line's are);
                // record the placed ascent so that the boxes of `lines()`
                // still have the full height.
                line.strut_ascent = Some(placed_ascent);
            }
            // Every line then moves from CoreText's whole point to the device
            // pixel, by as much, so that they stay level with each other. Its
            // box stays where it is.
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
    LaidLines {
        strikethrough: has_strikethrough(prepared),
        lines,
        height,
        attachments,
    }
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

// ---- Drawing (main thread) ----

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

/// What a text view draws: the text, its final layout and content box.
pub(crate) struct DrawnText {
    /// The text (spans, links, selection options).
    pub(crate) text: std::sync::Arc<AttributedText>,
    /// Its final layout ([`CoreTextLayout`]).
    pub(crate) layout: TextLayout,
    /// The content box in the view (inside padding and borders).
    pub(crate) content: nsh_core::Bounds<nsh_core::Points>,
    /// It was last drawn in a layer smaller than its box (a view waiting
    /// to be placed, `Mounter::unplaced`, or animating up from a smaller
    /// `LayoutAnimation` frame): its picture misses what passes that
    /// layer, so it draws again as it grows.
    pub(crate) cut: std::cell::Cell<bool>,
    /// The selection of selectable text, kept across new content.
    selection: Option<Selection>,
    /// The part of a selectable view's selection in this text
    /// ([`crate::selectable_view`]).
    area_range: std::cell::Cell<Option<(u32, u32)>>,
    /// Its picture painted off the main thread, until it is first drawn
    /// ([`show_raster`]).
    raster: std::cell::Cell<Option<raster::Raster>>,
    /// Dedicated highlight layer for text selection, kept separate from the
    /// glyph backing store so dragging a selection never invalidates the
    /// off-thread IOSurface raster or forces main-thread CoreText redraws.
    selection_layer: RefCell<Option<Retained<CAShapeLayer>>>,
}

impl Drop for DrawnText {
    fn drop(&mut self) {
        if let Some(layer) = self.selection_layer.get_mut().take() {
            crate::surface::quiet(|| layer.removeFromSuperlayer());
        }
    }
}

impl DrawnText {
    /// Active selection range (`start < end`), from this text's own selection
    /// or its enclosing selectable view.
    fn selected_range(&self) -> Option<(u32, u32)> {
        self.selection
            .as_ref()
            .and_then(|s| s.range.get())
            .or(self.area_range.get())
            .filter(|(a, b)| a < b)
    }

    /// Some of it is selected: its own selection or a selectable view's.
    pub(crate) fn shows_selection(&self) -> bool {
        self.selected_range().is_some()
    }

    /// Whether this text holds an active dedicated selection `CAShapeLayer`.
    pub(crate) fn has_selection_layer(&self) -> bool {
        self.selection_layer.borrow().is_some()
    }

    /// Whether this text's selection must paint inside its content layer
    /// rather than a separate `CAShapeLayer`: inline span backgrounds are
    /// baked into the content bitmap beneath the glyphs, so the selection
    /// tint must paint between those backgrounds and the glyphs.
    fn paints_selection_inline(&self) -> bool {
        self.text.has_backgrounds()
    }
}

/// A text view got new text or a new layout, and the picture of it the
/// engine thread painted, if it did ([`prerender_into`]).
pub(crate) fn set(
    surface: &crate::surface::Surface,
    view: &crate::view::NshView,
    text: &std::sync::Arc<AttributedText>,
    layout: &TextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
    raster: Option<raster::Raster>,
) {
    let mut old = view.state_mut().text.take();
    let was = old.as_ref().is_some_and(|o| o.text.is_selectable());
    let cut = old.as_ref().is_some_and(|o| o.cut.get());
    // The area's selection is set again at the end of the batch; the same
    // content keeps its part until then.
    let area_range = old
        .as_ref()
        .filter(|o| o.text.text == text.text)
        .and_then(|o| o.area_range.get());
    let old_layer = old
        .as_ref()
        .and_then(|o| o.selection_layer.borrow_mut().take());
    let had_layer = old_layer.is_some();
    let selection = if text.is_selectable() {
        match old.as_mut().and_then(|o| {
            let same_text = o.text.text == text.text;
            o.selection.take().map(|s| (same_text, s))
        }) {
            Some((same_text, s)) => {
                if !same_text {
                    s.range.set(None);
                }
                Some(s)
            }
            None => Some(Selection::default()),
        }
    } else {
        None
    };
    let has_selection =
        selection.as_ref().and_then(|s| s.range.get()).is_some() || area_range.is_some();
    view.state_mut().text = Some(Box::new(DrawnText {
        text: text.clone(),
        layout: layout.clone(),
        content,
        cut: std::cell::Cell::new(cut),
        selection,
        area_range: std::cell::Cell::new(area_range),
        raster: std::cell::Cell::new(raster),
        selection_layer: RefCell::new(old_layer),
    }));
    if was != text.is_selectable() {
        // The I-beam.
        crate::input::cursor_changed(surface);
    }
    // The mounter draws it, when it shows.
    view.restyle();
    if had_layer || has_selection {
        crate::surface::quiet(|| sync_selection(view));
    }
}

/// Whether `view` already shows what it would draw with these: only its box's
/// width changed, keeping the layout (`Core::flush_text`). A selection's rects
/// reach the box's right edge, so a view with one draws again.
pub(crate) fn draws_the_same(
    view: &crate::view::NshView,
    text: &std::sync::Arc<AttributedText>,
    layout: &TextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
) -> bool {
    let state = view.state();
    let Some(drawn) = &state.text else {
        return false;
    };
    std::sync::Arc::ptr_eq(&drawn.text, text)
        && std::sync::Arc::ptr_eq(&drawn.layout.0, &layout.0)
        && drawn.content.origin == content.origin
        && drawn.content.size.height == content.size.height
        && !drawn.shows_selection()
}

/// What of `view` draws otherwise with these ([`Damage`], view coordinates,
/// y down): nothing when it already shows them ([`draws_the_same`]), the
/// lines of the characters drawn otherwise when only colors or hidden runs
/// changed in the same layout and box (the core's colors-only path: a
/// word-by-word fade shows a word or two of a long paragraph per frame),
/// else all of it.
///
/// A line's part reaches from the top to the bottom of its glyphs' ink and
/// its typographic box, past them by what decorations and the text's shadow
/// add, across the view's width: a glyph's ink, an ellipsis or a selection
/// may stand anywhere along the line. What the rect cuts through is drawn
/// again whole, as `draw` walks every line under the clip.
pub(crate) fn damage(
    view: &crate::view::NshView,
    text: &std::sync::Arc<AttributedText>,
    layout: &TextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
) -> nsh_core::canvas::Damage {
    use nsh_core::canvas::Damage;
    if draws_the_same(view, text, layout, content) {
        return Damage::None;
    }
    let state = view.state();
    let Some(drawn) = &state.text else {
        return Damage::All;
    };
    let partial = std::sync::Arc::ptr_eq(&drawn.layout.0, &layout.0)
        && drawn.content == content
        && !drawn.cut.get()
        && !(drawn.paints_selection_inline() && drawn.shows_selection());
    if !partial {
        return Damage::All;
    }
    let Some(laid) = layout.downcast::<CoreTextLayout>() else {
        return Damage::All;
    };
    recolored_damage(
        &drawn.text,
        text,
        laid,
        content,
        view.ns().frame().size.width,
    )
}

/// The lines `new` draws otherwise than `old` in `layout` ([`damage`]),
/// `width` wide; all of it unless only colors or hidden runs changed.
fn recolored_damage(
    old: &AttributedText,
    new: &AttributedText,
    layout: &CoreTextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
    width: CGFloat,
) -> nsh_core::canvas::Damage {
    use nsh_core::canvas::Damage;
    let Some(ranges) = old.recolored_ranges(new) else {
        return Damage::All;
    };
    if ranges.is_empty() {
        return Damage::None;
    }
    // Never drawn yet: nothing to keep, and no lines to look up.
    let Some(lines) = layout.laid.get() else {
        return Damage::All;
    };
    let (above, below) = ink_margins(old, new);
    let height = content.size.height.0 as CGFloat;
    let (mut top, mut bottom) = (CGFloat::INFINITY, CGFloat::NEG_INFINITY);
    let last = lines.lines.len().saturating_sub(1);
    for (i, line) in lines.lines.iter().enumerate() {
        let start = line.range.location.max(0) as u32;
        let end = line.hit_end.max(line.range.location) as u32;
        // Characters past the last line shown lend their style to its
        // ellipsis.
        let end = if i == last { u32::MAX } else { end };
        if !ranges.iter().any(|r| r.start < end && start < r.end) {
            continue;
        }
        let (mut ascent, mut descent) = (0.0, 0.0);
        // SAFETY: a valid line and out pointers; no options that need
        // more.
        let ink = unsafe {
            line.line
                .typographic_bounds(&mut ascent, &mut descent, std::ptr::null_mut());
            line.line
                .bounds_with_options(CTLineBoundsOptions::UseGlyphPathBounds)
        };
        let (mut high, mut low) = (ascent, -descent);
        if !ink.is_empty() && ink.size.height.is_finite() {
            high = high.max(ink.origin.y + ink.size.height);
            low = low.min(ink.origin.y);
        }
        // Lines stand y up from the bottom of the box, as `draw` places
        // them.
        top = top.min(height - (line.origin.y + high) - above);
        bottom = bottom.max(height - (line.origin.y + low) + below);
    }
    if top >= bottom {
        return Damage::All;
    }
    let y = content.origin.y.0 as CGFloat;
    let (top, bottom) = ((y + top).floor(), (y + bottom).ceil());
    Damage::Rect(content_box(0.0, top, width, bottom - top))
}

/// How far past its lines' boxes and glyphs `old` or `new` text draws
/// above and below a line: anti-aliasing, decorations off the glyphs and
/// the text's shadow with its blur.
fn ink_margins(old: &AttributedText, new: &AttributedText) -> (CGFloat, CGFloat) {
    /// Anti-aliasing, with room for rounding at any scale.
    const AA: f32 = 2.0;
    let (mut above, mut below) = (AA, AA);
    for span in old.spans.iter().chain(&new.spans) {
        let style = &span.style;
        if !style.decoration.underline && !style.decoration.line_through {
            continue;
        }
        let thickness = style
            .decoration_thickness
            .map_or(style.font_size.0 * 0.1, |t| t.0)
            .max(1.0);
        // Double and wavy lines reach a thickness or two past their center;
        // the font's own underline sits within its descent.
        let reach = thickness * 3.0 + style.underline_offset.map_or(0.0, |o| o.0.abs());
        below = below.max(AA + reach);
        above = above.max(AA + thickness * 3.0);
    }
    if let Some(shadow) = new.shadow {
        let blur = shadow.radius.0.max(0.0) * 2.0;
        above += blur + (-shadow.offset_y.0).max(0.0);
        below += blur + shadow.offset_y.0.max(0.0);
    }
    (above as CGFloat, below as CGFloat)
}

/// Conservative right and bottom margins (in points) beyond typographic bounds
/// for tight off-thread text rasterization: italic/glyph overhang,
/// anti-aliasing, underlines/strikethroughs, and drop-shadow blur/offset.
pub(super) fn paint_margins(text: &AttributedText) -> (CGFloat, CGFloat) {
    const AA: f32 = 2.0;
    let mut max_font = 0.0_f32;
    let mut below = AA;
    for span in &text.spans {
        let style = &span.style;
        max_font = max_font.max(style.font_size.0);
        if style.decoration.underline || style.decoration.line_through {
            let thickness = style
                .decoration_thickness
                .map_or(style.font_size.0 * 0.1, |t| t.0)
                .max(1.0);
            let reach = thickness * 3.0 + style.underline_offset.map_or(0.0, |o| o.0.abs());
            below = below.max(AA + reach);
        }
    }
    let mut right = (max_font * 0.35).max(4.0);
    if let Some(shadow) = text.shadow {
        let blur = shadow.radius.0.max(0.0) * 3.0;
        right += blur + shadow.offset_x.0.max(0.0);
        below += blur + shadow.offset_y.0.max(0.0);
    }
    (right as CGFloat, below as CGFloat)
}

/// The view draws selectable text: mouse drags over it select rather
/// than scroll, and its pointer is the I-beam.
pub(crate) fn selectable(state: &crate::view::ViewState) -> bool {
    state.text.as_ref().is_some_and(|t| t.text.is_selectable())
}

/// Shows the picture of `view`'s text painted off the main thread in its
/// content `layer`, instead of drawing it there; whether it did. Only the
/// text's first drawing may: the raster goes either way, and it holds
/// nothing of a selection or of an animated or transitioning color.
pub(crate) fn show_raster(view: &crate::view::NshView, layer: &objc2_quartz_core::CALayer) -> bool {
    let state = view.state();
    let Some(drawn) = &state.text else {
        return false;
    };
    let Some(raster) = drawn.raster.take() else {
        return false;
    };
    let plain = !(drawn.paints_selection_inline() && drawn.shows_selection())
        && !state.clips_background_to_text()
        && state.anim().color.is_none()
        && state.live.as_ref().and_then(|l| l.text_color()).is_none();
    if !plain || !raster::show(layer, &raster) {
        return false;
    }
    drawn.cut.set(cut(drawn.content, layer.bounds().size));
    true
}

/// Gives `view` the picture of its text the engine thread painted again
/// into a new atlas ([`Rasters::take_moved`]), for its content `layer`,
/// which shows the text's place in an old one, to show instead; whether it
/// does. Not when the view's text changed since, or has a picture of a
/// later batch still to show.
pub(crate) fn show_moved(
    view: &crate::view::NshView,
    layer: &objc2_quartz_core::CALayer,
    moved: raster::Raster,
) -> bool {
    {
        let state = view.state();
        let Some(drawn) = &state.text else {
            return false;
        };
        let pending = drawn.raster.take();
        if pending.is_some() || !moved.shows(&drawn.text, &drawn.layout) {
            drawn.raster.set(pending);
            return false;
        }
        drawn.raster.set(Some(moved));
    }
    show_raster(view, layer)
}

/// Drops the picture of `view`'s text painted off the main thread: it is
/// out of sight, and is drawn when it shows.
pub(crate) fn drop_raster(view: &crate::view::NshView) {
    if let Some(drawn) = &view.state().text {
        drawn.raster.take();
    }
}

#[cfg(test)]
pub(crate) static DRAW_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Draws a text view's text (in its content layer's `drawLayer:inContext:`;
/// the context is y down). `layer` is that layer's size, which says whether
/// the picture holds all of the text; the context's clip does not, as a
/// redraw of a few recolored lines ([`damage`]) clips to them.
pub(crate) fn draw(cx: &CGContext, state: &crate::view::ViewState, layer: CGSize) {
    #[cfg(test)]
    DRAW_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Some(drawn) = &state.text else { return };
    let Some(text) = drawn.layout.downcast::<CoreTextLayout>() else {
        return;
    };
    drawn.cut.set(cut(drawn.content, layer));
    // An animated color, or a transition of the text's color.
    let color = state
        .anim()
        .color
        .or_else(|| state.live.as_ref()?.text_color());
    let selected = drawn
        .paints_selection_inline()
        .then(|| drawn.selected_range())
        .flatten();
    if let Some((background, gradients)) = state.text_background() {
        let size = CGSize::new(
            state.frame.size.width.0 as CGFloat,
            state.frame.size.height.0 as CGFloat,
        );
        paint_clipped_background(
            cx,
            &drawn.text,
            text,
            drawn.content,
            background,
            gradients,
            size,
        );
    }
    paint(cx, &drawn.text, text, drawn.content, selected, color);
}

/// `backgroundClip: "text"`: paints the view's background (a box of
/// `size`) inside the glyphs of `text`, laid out in `content`, under them.
fn paint_clipped_background(
    cx: &CGContext,
    attributed: &AttributedText,
    text: &CoreTextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
    background: Color,
    gradients: &[nsh_core::Gradient],
    size: CGSize,
) {
    use nsh_platform_apple::background_clip;
    let space = background_clip::text_to_view(CGRect::new(
        CGPoint::new(content.origin.x.0 as CGFloat, content.origin.y.0 as CGFloat),
        CGSize::new(
            content.size.width.0 as CGFloat,
            content.size.height.0 as CGFloat,
        ),
    ));
    let glyphs = CGMutablePath::new();
    for line in &text.lines {
        background_clip::add_line_glyphs(&glyphs, attributed, &line.line, line.origin, space);
    }
    background_clip::paint(cx, &glyphs, background, gradients, size);
}

/// Removes `view`'s selection highlight layer without touching its text glyphs.
pub(crate) fn clear_selection_layer(view: &crate::view::NshView) {
    let Some(state) = view.try_state() else {
        return;
    };
    if let Some(drawn) = &state.text
        && let Some(layer) = drawn.selection_layer.borrow_mut().take()
    {
        layer.removeFromSuperlayer();
    }
}

fn is_below_in_host(
    host: &objc2_quartz_core::CALayer,
    layer: &objc2_quartz_core::CALayer,
    below: &objc2_quartz_core::CALayer,
) -> bool {
    if !layer
        .superlayer()
        .is_some_and(|parent| std::ptr::eq(&*parent, host))
    {
        return false;
    }
    // SAFETY: main-thread read of the host's sublayers.
    let Some(sublayers) = (unsafe { host.sublayers() }) else {
        return false;
    };
    let mut seen_layer = false;
    for sub in sublayers.iter() {
        if std::ptr::eq(&*sub, layer) {
            seen_layer = true;
        } else if std::ptr::eq(&*sub, below) {
            return seen_layer;
        }
    }
    false
}

/// Keeps a leaf text's selection `CAShapeLayer` aligned with its content
/// layer's position, transform, visibility and opacity without recomputing
/// selection rects.
pub(crate) fn sync_selection_geometry(view: &crate::view::NshView) {
    let Some(placement) = view.selection_placement() else {
        clear_selection_layer(view);
        return;
    };
    let Some(state) = view.try_state() else {
        return;
    };
    let Some(drawn) = &state.text else {
        return;
    };
    let slot = drawn.selection_layer.borrow();
    let Some(layer) = slot.as_ref() else {
        return;
    };
    if let Some(below) = &placement.below {
        if !is_below_in_host(&placement.host, layer, below) {
            layer.removeFromSuperlayer();
            placement.host.insertSublayer_below(layer, Some(below));
        }
    } else if !layer
        .superlayer()
        .is_some_and(|parent| std::ptr::eq(&*parent, &*placement.host))
    {
        layer.removeFromSuperlayer();
        placement.host.addSublayer(layer);
    }
    if layer.position() != placement.position {
        layer.setPosition(placement.position);
    }
    if layer.transform() != placement.transform {
        layer.setTransform(placement.transform);
    }
    if layer.zPosition() != placement.z {
        layer.setZPosition(placement.z);
    }
    if layer.opacity() != placement.opacity {
        layer.setOpacity(placement.opacity);
    }
    if layer.isHidden() != placement.hidden {
        layer.setHidden(placement.hidden);
    }
}

/// Synchronizes `view`'s dedicated selection `CAShapeLayer` with its current
/// selection range without invalidating the off-thread glyph `IOSurface`.
///
/// The layer is always placed strictly behind the text's glyphs (below the
/// content layer in the parent's layer for leaf text, or at `decor::BEHIND *
/// 0.75` behind the content layer in the view's own layer for non-leaf text).
/// Texts with inline span backgrounds paint selection inline between those
/// backgrounds and the glyphs instead.
pub(crate) fn sync_selection(view: &crate::view::NshView) {
    let info = {
        let state = view.state();
        let Some(drawn) = &state.text else {
            return;
        };
        if drawn.paints_selection_inline() {
            if let Some(layer) = drawn.selection_layer.borrow_mut().take() {
                layer.removeFromSuperlayer();
            }
            return;
        }
        let Some(range) = drawn.selected_range() else {
            if let Some(layer) = drawn.selection_layer.borrow_mut().take() {
                layer.removeFromSuperlayer();
            }
            return;
        };
        let Some(layout) = drawn.layout.downcast::<CoreTextLayout>() else {
            if let Some(layer) = drawn.selection_layer.borrow_mut().take() {
                layer.removeFromSuperlayer();
            }
            return;
        };
        let mut rects = Vec::new();
        for shown in drawn.text.visible_ranges(range.0..range.1) {
            rects.extend(selection_rects(
                layout,
                drawn.content,
                (shown.start, shown.end),
            ));
        }
        if rects.is_empty() {
            if let Some(layer) = drawn.selection_layer.borrow_mut().take() {
                layer.removeFromSuperlayer();
            }
            return;
        }
        let extra_width = if !state.clips() && !drawn.text.no_wrap {
            Some(hanging_width(drawn.content, layout.hanging_reach(), 0.0))
        } else {
            None
        };
        (selection_tint(&drawn.text), rects, extra_width)
    };
    let (tint, rects, extra_width) = info;
    let Some(placement) = view.selection_placement() else {
        clear_selection_layer(view);
        return;
    };
    let width = extra_width.map_or(placement.size.width, |w| placement.size.width.max(w));
    let height = placement.size.height;
    let state = view.state();
    let Some(drawn) = &state.text else {
        return;
    };
    let mut slot = drawn.selection_layer.borrow_mut();
    let layer = slot.get_or_insert_with(|| {
        let l = CAShapeLayer::new();
        l.setAnchorPoint(CGPoint::ZERO);
        l.setStrokeColor(None);
        l
    });
    if let Some(below) = &placement.below {
        if !is_below_in_host(&placement.host, layer, below) {
            layer.removeFromSuperlayer();
            placement.host.insertSublayer_below(layer, Some(below));
        }
    } else if !layer
        .superlayer()
        .is_some_and(|parent| std::ptr::eq(&*parent, &*placement.host))
    {
        layer.removeFromSuperlayer();
        placement.host.addSublayer(layer);
    }
    let bounds = CGRect::new(CGPoint::ZERO, CGSize::new(width, height));
    if layer.bounds() != bounds {
        layer.setBounds(bounds);
    }
    if layer.position() != placement.position {
        layer.setPosition(placement.position);
    }
    if layer.transform() != placement.transform {
        layer.setTransform(placement.transform);
    }
    if layer.zPosition() != placement.z {
        layer.setZPosition(placement.z);
    }
    if layer.opacity() != placement.opacity {
        layer.setOpacity(placement.opacity);
    }
    if layer.isHidden() != placement.hidden {
        layer.setHidden(placement.hidden);
    }
    let flipped = layer.contentsAreFlipped();
    let path = CGMutablePath::new();
    for r in rects {
        let rect = if flipped {
            r
        } else {
            CGRect::new(
                CGPoint::new(r.origin.x, height - (r.origin.y + r.size.height)),
                r.size,
            )
        };
        // SAFETY: valid mutable path and rect, no transform.
        unsafe { CGMutablePath::add_rect(Some(&path), std::ptr::null(), rect) };
    }
    layer.setFillColor(Some(&cg_color(tint)));
    layer.setPath(Some(path.as_ref()));
}

/// The width of the layer a text whose view is `width` wide draws in: a
/// `whitespace-nowrap` line the core laid out past the view's box
/// (`content`) shows past it, as `overflow` is visible, unless the view
/// clips.
///
/// A selected wrapping text painted inline (`has_backgrounds`) also takes in
/// the whitespace its lines hang past the box, so the highlight of a space a
/// line wrapped at shows (DiffView's soft-wrapped parts, #6110). Plain text
/// expands its dedicated selection `CAShapeLayer` in [`sync_selection`]
/// without resizing or redrawing the glyph layer.
pub(crate) fn drawn_width(drawn: &DrawnText, width: CGFloat, clips: bool) -> CGFloat {
    let width = overflow_width(&drawn.text, drawn.content, width, clips);
    if clips || drawn.text.no_wrap || !drawn.paints_selection_inline() || !drawn.shows_selection() {
        return width;
    }
    let Some(layout) = drawn.layout.downcast::<CoreTextLayout>() else {
        return width;
    };
    hanging_width(drawn.content, layout.hanging_reach(), width)
}

/// The width of a layer `width` wide that takes in lines reaching `reach`
/// past the left edge of the box `content`.
fn hanging_width(
    content: nsh_core::Bounds<nsh_core::Points>,
    reach: CGFloat,
    width: CGFloat,
) -> CGFloat {
    width.max((content.origin.x.0 as CGFloat + reach).ceil())
}

/// [`drawn_width`] of `text` in its box `content`.
pub(crate) fn overflow_width(
    text: &AttributedText,
    content: nsh_core::Bounds<nsh_core::Points>,
    width: CGFloat,
    clips: bool,
) -> CGFloat {
    if !text.no_wrap || clips {
        return width;
    }
    let reach = (content.origin.x.0 + content.size.width.0) as CGFloat;
    width.max(reach.ceil())
}

/// Whether a picture drawn in a layer of `layer`'s size misses some of a
/// text whose box is `content`. A layer on its way to the box's size (a
/// `LayoutAnimation`'s frames) counts as smaller even where its picture,
/// in whole pixels, reaches the box: the text is drawn again at the size it
/// stays at.
fn cut(content: nsh_core::Bounds<nsh_core::Points>, layer: CGSize) -> bool {
    layer.width < (content.origin.x.0 + content.size.width.0) as CGFloat
        || layer.height < (content.origin.y.0 + content.size.height.0) as CGFloat
}

/// Paints `text` laid out as `layout` in its box `content` (the context is
/// y down, in points): its span backgrounds, the `selected` characters'
/// highlight and the glyphs, in `color` over the spans' own when one is
/// given. Main-thread state stays out of it, so a text can be painted off
/// the main thread ([`raster`]).
fn paint(
    cx: &CGContext,
    attributed: &AttributedText,
    text: &CoreTextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
    selected: Option<(u32, u32)>,
    color: Option<Color>,
) {
    use objc2_core_foundation::CGAffineTransform;
    let c = Some(cx);
    CGContext::save_g_state(c);
    if attributed.has_backgrounds() {
        draw_backgrounds(cx, attributed, text, content);
    }
    if let Some(range) = selected {
        CGContext::set_fill_color_with_color(c, Some(&cg_color(selection_tint(attributed))));
        // Hidden characters show no highlight, as nothing of them shows.
        for shown in attributed.visible_ranges(range.0..range.1) {
            for rect in selection_rects(text, content, (shown.start, shown.end)) {
                CGContext::fill_rect(c, rect);
            }
        }
    }
    // CoreText draws in a y-up space with the origin at the bottom of the
    // box.
    CGContext::set_text_matrix(
        c,
        CGAffineTransform {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        },
    );
    CGContext::translate_ctm(
        c,
        content.origin.x.0 as CGFloat,
        (content.origin.y.0 + content.size.height.0) as CGFloat,
    );
    CGContext::scale_ctm(c, 1.0, -1.0);
    if let Some(shadow) = attributed.shadow {
        // Shadow offsets are in the layer's base space, which is y up under
        // AppKit's flipped context: a positive offset must still go down.
        CGContext::set_shadow_with_color(
            c,
            CGSize::new(shadow.offset_x.0 as CGFloat, -shadow.offset_y.0 as CGFloat),
            shadow.radius.0 as CGFloat,
            Some(&cg_color(shadow.color)),
        );
    }
    // An animated color, or a transition of the text's color: the text
    // (decorations too) drawn as is into a layer, then painted over in the
    // color where it drew, so its antialiasing stays; the layer casts the
    // shadow.
    if color.is_some() {
        // SAFETY: no auxiliary info.
        unsafe { CGContext::begin_transparency_layer(c, None) };
    }
    let mut stretches = Stretches::new(attributed);
    for line in &text.lines {
        draw_glyphs(cx, line, &mut stretches);
        if text.strikethrough {
            draw_decorations(cx, line, &mut stretches);
        }
    }
    if let Some(color) = color {
        CGContext::set_blend_mode(c, objc2_core_graphics::CGBlendMode::SourceIn);
        CGContext::set_fill_color_with_color(c, Some(&cg_color(color)));
        // Wherever the text drew (glyphs may reach past the box); the clip
        // bounds the rest.
        CGContext::fill_rect(c, CGContext::clip_bounding_box(c));
        CGContext::end_transparency_layer(c);
    }
    CGContext::restore_g_state(c);
}

/// Fills the span backgrounds of `layout` (view coordinates, y down),
/// behind the selection and the glyphs: per line, its runs (CoreText
/// splits them where a background starts or ends) joined by
/// [`nsh_core::BackgroundBox::join`], as tall as their fonts.
fn draw_backgrounds(
    cx: &CGContext,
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
            CGContext::set_fill_color_with_color(c, Some(&cg_color(b.background.color)));
            CGContext::add_path(c, Some(&path));
            CGContext::fill_path(c);
        });
    }
}

/// A laid out line in the content box (y down, points: the box
/// [`CoreTextLayout::lines`] are reported in).
struct LineBox<'a> {
    line: &'a CTLine,
    /// Its characters.
    start: CFIndex,
    end: CFIndex,
    /// `end` without a hard break's characters: the last caret position.
    content_end: CFIndex,
    /// The x of its origin.
    x: CGFloat,
    top: CGFloat,
    /// Below the descent (the leading excluded).
    bottom: CGFloat,
    /// The space below `bottom` the line reports as part of its height.
    leading: CGFloat,
    width: CGFloat,
}

impl<'a> LineBox<'a> {
    fn of(layout: &CoreTextLayout, l: &'a LaidLine) -> Self {
        let (mut ascent, mut descent, mut leading) = (0.0, 0.0, 0.0);
        // SAFETY: valid out pointers.
        let width = unsafe {
            l.line
                .typographic_bounds(&mut ascent, &mut descent, &mut leading)
        };
        if let Some(strut) = l.strut_ascent {
            let total = (ascent + descent + leading).max(layout.line_height);
            ascent = strut;
            descent = (total - leading - strut).max(0.0);
        }
        let start = l.range.location.max(0);
        let end = l.hit_end.max(start);
        LineBox {
            line: &l.line,
            start,
            end,
            content_end: end.saturating_sub(l.break_len).max(start),
            x: l.origin.x,
            // As `TextEngine::lines` places it.
            top: layout.height - (l.origin.y + ascent),
            bottom: layout.height - (l.origin.y - descent),
            leading,
            width,
        }
    }

    /// Its height as `TextEngine::lines` reports it.
    fn height(&self) -> CGFloat {
        self.bottom - self.top + self.leading
    }

    /// The x of the caret before character `index`.
    fn x_of(&self, index: CFIndex) -> CGFloat {
        // SAFETY: a valid line; no secondary offset wanted.
        self.x
            + unsafe {
                self.line
                    .offset_for_string_index(index, std::ptr::null_mut())
            }
    }

    /// The x of the caret at `index`: where the characters before it end
    /// (`upstream`) or the ones after it start, which differ where
    /// bidirectional text meets.
    fn caret_x(&self, index: CFIndex, upstream: bool) -> CGFloat {
        let mut secondary = CGFloat::NAN;
        // SAFETY: a valid line and out pointer.
        let primary = unsafe { self.line.offset_for_string_index(index, &mut secondary) };
        // CoreText may leave the secondary offset alone where there is none.
        self.x
            + if upstream && secondary.is_finite() {
                secondary
            } else {
                primary
            }
    }

    /// The caret index nearest to `x`.
    fn caret_at(&self, x: CGFloat) -> CFIndex {
        // SAFETY: a valid line.
        let index = unsafe {
            self.line
                .string_index_for_position(CGPoint::new(x - self.x, 0.0))
        };
        index.clamp(self.start, self.end)
    }

    /// How far `y` is above or below it (0 inside).
    fn distance(&self, y: CGFloat) -> CGFloat {
        if y < self.top {
            self.top - y
        } else if y > self.bottom {
            y - self.bottom
        } else {
            0.0
        }
    }

    /// Fills `spans` with the stretches of x the characters `a..b` cover,
    /// left to right, adjacent ones joined: one per run (bidirectional text
    /// splits a range), through the line's end when the range goes on past
    /// it. The ellipsis token is never covered.
    fn spans(&self, a: CFIndex, b: CFIndex, spans: &mut Vec<(CGFloat, CGFloat)>) {
        spans.clear();
        let past = b > self.end;
        let (a, b) = (a.max(self.start), b.min(self.end));
        let (mut text_left, mut text_right) = (CGFloat::INFINITY, CGFloat::NEG_INFINITY);
        let (mut first_rtl, mut last_rtl, mut any_rtl) = (false, false, false);
        // SAFETY: the line's own run array (of CTRuns).
        let runs = unsafe { self.line.glyph_runs() };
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
            any_rtl |= rtl;
            text_left = text_left.min(left);
            text_right = text_right.max(right);
            let run_end = range.location + range.length;
            if range.location <= self.start {
                first_rtl = rtl;
            }
            if run_end >= self.end {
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
                    self.x_of(index)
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
        // join into it. Left-to-right, the characters of a range sit side by
        // side, so its spans join whatever room the runs leave between them
        // (a font's side bearings where a fallback font takes over).
        spans.dedup_by(|(left, right), kept| {
            let joins = !any_rtl || *left <= kept.1 + 0.01;
            if joins {
                kept.1 = kept.1.max(*right);
            }
            joins
        });
    }
}

/// The lines of `layout` in its content box.
fn line_boxes(layout: &CoreTextLayout) -> impl Iterator<Item = LineBox<'_>> {
    layout.lines.iter().map(|l| LineBox::of(layout, l))
}

/// How many UTF-16 units of a hard line break (`\n`, `\r\n`, ...) end the
/// characters `range` of `string`.
fn break_len(string: &CFAttributedString, range: CFRange) -> CFIndex {
    let Some(chars) = string.string() else {
        return 0;
    };
    let end = range.location + range.length;
    let len = chars.length();
    let at = |i: CFIndex| {
        if i < range.location.max(0) || i >= end.min(len) {
            return None;
        }
        // SAFETY: an index within the string.
        Some(unsafe { chars.character_at_index(i) })
    };
    match at(end - 1).and_then(|u| char::from_u32(u.into())) {
        Some('\n') if at(end - 2) == Some(0x0d) => 2,
        Some(c) if nsh_core::TextLineBreak::is_mandatory(c) => 1,
        _ => 0,
    }
}

/// A UTF-16 offset as a CoreText index.
fn to_index(offset: u32) -> CFIndex {
    CFIndex::try_from(offset).unwrap_or(CFIndex::MAX)
}

/// A CoreText index as a UTF-16 offset.
fn to_offset(index: CFIndex) -> u32 {
    u32::try_from(index.max(0)).unwrap_or(u32::MAX)
}

/// A box in the content box from CoreText numbers.
fn content_box(x: CGFloat, y: CGFloat, width: CGFloat, height: CGFloat) -> Bounds<Points> {
    Bounds::new(
        Point::new(Points(x as f32), Points(y as f32)),
        Size::new(Points(width as f32), Points(height as f32)),
    )
}

impl CoreTextLayout {
    /// The caret position nearest `(x, y)` (the content box, y down): on
    /// the line at that height (the first above the text, the last below
    /// it), at the caret edge nearest x. Past the end of a soft wrapped line
    /// it is the line's end, upstream; a hard break is never passed.
    pub(crate) fn hit_test(&self, x: CGFloat, y: CGFloat) -> TextPosition {
        let mut found = None;
        for (i, b) in line_boxes(self).enumerate() {
            let below = y >= b.top + b.height();
            found = Some((i, b));
            if !below {
                break;
            }
        }
        let Some((i, line)) = found else {
            return TextPosition::default();
        };
        let index = line.caret_at(x).min(line.content_end);
        let wrapped = line.content_end == line.end
            && self
                .lines
                .get(i + 1)
                .is_some_and(|next| next.range.location == line.end);
        let affinity = if wrapped && index == line.end && index > line.start {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        TextPosition::new(to_offset(index), affinity)
    }

    /// The caret at `position` (the content box, y down): a box of no width
    /// as high as its line; `None` without lines.
    pub(crate) fn caret_rect(&self, position: TextPosition) -> Option<Bounds<Points>> {
        // `TextPosition::line` picks the line from the ranges alone.
        let ranges: Vec<nsh_core::TextLine> = self
            .lines
            .iter()
            .map(|l| nsh_core::TextLine {
                start: to_offset(l.range.location),
                end: to_offset(l.hit_end),
                ..Default::default()
            })
            .collect();
        let line = self.lines.get(position.line(&ranges)?)?;
        let line = LineBox::of(self, line);
        let index = to_index(position.offset).clamp(line.start, line.content_end);
        let upstream = position.affinity == Affinity::Upstream && index > line.start;
        Some(content_box(
            line.caret_x(index, upstream),
            line.top,
            0.0,
            line.height(),
        ))
    }

    /// Appends the boxes (the content box, y down) covering the characters
    /// of `range`, line high, one per stretch of adjacent characters of
    /// each line.
    pub(crate) fn range_rects(&self, range: Range<u32>, out: &mut Vec<Bounds<Points>>) {
        if range.start >= range.end {
            return;
        }
        let (a, b) = (to_index(range.start), to_index(range.end));
        let mut spans = Vec::new();
        for line in line_boxes(self).filter(|l| l.end > a && l.start < b) {
            line.spans(a, b, &mut spans);
            out.extend(
                spans
                    .iter()
                    .map(|&(x1, x2)| content_box(x1, line.top, x2 - x1, line.height())),
            );
        }
    }
}

/// The UTF-16 offset of the character at `(x, y)` (view coordinates), with
/// a little slack around the glyphs; `None` off the text.
pub(crate) fn char_at(state: &crate::view::ViewState, x: f32, y: f32) -> Option<u32> {
    let drawn = state.text.as_ref()?;
    let layout = drawn.layout.downcast::<CoreTextLayout>()?;
    let content = drawn.content;
    let (x, y) = (
        (x - content.origin.x.0) as CGFloat,
        (y - content.origin.y.0) as CGFloat,
    );
    const SLACK: CGFloat = 4.0;
    let line = line_boxes(layout)
        .filter(|l| x >= l.x - SLACK && x <= l.x + l.width + SLACK && l.distance(y) <= SLACK)
        .min_by(|a, b| a.distance(y).total_cmp(&b.distance(y)))?;
    let index = line.caret_at(x);
    // The caret nearest the point: the character is the one before it when
    // the point is left of the caret.
    let index = if x < line.x_of(index) && index > line.start {
        index - 1
    } else {
        index
    };
    (index < line.end.max(line.start + 1)).then_some(index as u32)
}

/// The pressable span (nested `<Text onPress>`) under `(x, y)` (view
/// coordinates).
pub(crate) fn link_at(
    state: &crate::view::ViewState,
    x: f32,
    y: f32,
) -> Option<nsh_core::TextLink> {
    let text = &state.text.as_ref()?.text;
    if text.links.is_empty() {
        return None;
    }
    text.link_at(char_at(state, x, y)?).copied()
}

/// The caret offset nearest `(x, y)` (view coordinates): on the nearest
/// line, at the caret position nearest x.
pub(crate) fn caret_at(state: &crate::view::ViewState, x: f32, y: f32) -> u32 {
    let Some(drawn) = state.text.as_ref() else {
        return 0;
    };
    let Some(layout) = drawn.layout.downcast::<CoreTextLayout>() else {
        return 0;
    };
    let content = drawn.content;
    layout
        .hit_test(
            (x - content.origin.x.0) as CGFloat,
            (y - content.origin.y.0) as CGFloat,
        )
        .offset
}

/// Where a selecting drag at `(x, y)` (view coordinates) puts the caret:
/// above the text its start, below it its end, as a browser selects when
/// the pointer leaves a text up or down; beside it, on the nearest line
/// ([`caret_at`]: past a line's end, its end).
fn drag_caret_at(state: &crate::view::ViewState, x: f32, y: f32) -> u32 {
    if let Some(drawn) = state.text.as_ref() {
        let content = drawn.content;
        if y < content.top().0 {
            return 0;
        }
        if y >= content.bottom().0 {
            return drawn.text.text.encode_utf16().count() as u32;
        }
    }
    caret_at(state, x, y)
}

/// The rectangles (view coordinates) the characters `start..end` of the
/// text view with `state` cover, one per line (the box of a selectable
/// view's selection, the test agent's spans).
pub(crate) fn range_rects(state: &crate::view::ViewState, start: u32, end: u32) -> Vec<CGRect> {
    let Some(drawn) = state.text.as_ref() else {
        return Vec::new();
    };
    let Some(layout) = drawn.layout.downcast::<CoreTextLayout>() else {
        return Vec::new();
    };
    selection_rects(layout, drawn.content, (start, end))
}

/// The rectangles (view coordinates) the selected `range` covers: the
/// layout's [`CoreTextLayout::range_rects`] moved to the content box.
fn selection_rects(
    layout: &CoreTextLayout,
    content: nsh_core::Bounds<nsh_core::Points>,
    (a, b): (u32, u32),
) -> Vec<CGRect> {
    let mut rects = Vec::new();
    layout.range_rects(a..b, &mut rects);
    rects
        .into_iter()
        .map(|r| {
            CGRect::new(
                CGPoint::new(
                    (content.origin.x.0 + r.origin.x.0) as CGFloat,
                    (content.origin.y.0 + r.origin.y.0) as CGFloat,
                ),
                CGSize::new(r.size.width.0 as CGFloat, r.size.height.0 as CGFloat),
            )
        })
        .collect()
}

// ---- Selection ----

/// How far (points) the mouse moves on selectable text before a drag
/// selects: past input's press slop where the press would fire (a link, an
/// `onPress`), so a click never does both.
const SELECT_SLOP: f32 = 3.0;
/// The same over a press target.
const SELECT_SLOP_PRESS: f32 = 10.0;

/// What a drag extends the selection by.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Unit {
    #[default]
    Char,
    Word,
    Paragraph,
}

/// The range selection of a selectable text view, desktop style: a mouse
/// drag selects characters, a double click words and a triple click the
/// paragraph (and drags on by them), Shift+click extends, Cmd+C copies,
/// Cmd+A selects all, Escape or a press anywhere else clears. Offsets are
/// UTF-16, as CoreText's string indices.
///
/// [`crate::input`] drives it ([`selection_down`], [`selection_drag`],
/// [`selection_up`], [`selection_key`]); the surface remembers which view
/// holds the selection ([`Selected`]).
#[derive(Default)]
pub(crate) struct Selection {
    /// The selected range (`start < end`).
    range: std::cell::Cell<Option<(u32, u32)>>,
    /// The range a drag started from (a caret, the word or paragraph
    /// pressed), which stays selected while it extends.
    anchor: std::cell::Cell<(u32, u32)>,
    unit: std::cell::Cell<Unit>,
    /// The pressed button moved far enough to select.
    dragging: std::cell::Cell<bool>,
    /// The press began over a press target (links, `onPress`).
    over_press: std::cell::Cell<bool>,
}

/// The text selection of a surface: the view whose text was last pressed
/// to select (it takes Cmd+A, and Cmd+C and Escape while it has a
/// selection), or the selectable view last pressed (`area`). Only one view
/// or area has a selection at a time, as a window has one focus.
#[derive(Default)]
pub(crate) struct Selected {
    view: RefCell<Option<objc2::rc::Weak<crate::view::ViewObj>>>,
    /// The selection of the selectable view last pressed.
    pub(crate) area: crate::selectable_view::AreaSelection,
}

impl Selected {
    fn get(&self) -> Option<crate::view::NshView> {
        let view = self.view.borrow().as_ref()?.load()?;
        crate::view::NshView::from_ns(&view)
    }

    fn set(&self, view: Option<&crate::view::NshView>) {
        *self.view.borrow_mut() = view.map(crate::view::NshView::weak);
    }

    /// The selected view, if its text has a selection.
    fn with_range(&self) -> Option<crate::view::NshView> {
        self.get()
            .filter(|v| with_selection(v, |s, _| s.range.get().is_some()) == Some(true))
    }
}

/// Runs `f` with `view`'s selection, if its text is selectable.
fn with_selection<R>(
    view: &crate::view::NshView,
    f: impl FnOnce(&Selection, &DrawnText) -> R,
) -> Option<R> {
    let state = view.state();
    let drawn = state.text.as_ref()?;
    Some(f(drawn.selection.as_ref()?, drawn))
}

fn update_selection_visual(view: &crate::view::NshView) {
    let inline = view
        .state()
        .text
        .as_ref()
        .is_some_and(|t| t.paints_selection_inline());
    if inline {
        crate::surface::quiet(|| {
            clear_selection_layer(view);
            view.redraw();
        });
    } else {
        crate::surface::quiet(|| sync_selection(view));
    }
}

/// Sets `view`'s selection (`None` or empty clears it).
fn select(view: &crate::view::NshView, range: Option<(u32, u32)>) {
    let range = range.filter(|(a, b)| a < b);
    if with_selection(view, |s, _| s.range.replace(range) != range) == Some(true) {
        update_selection_visual(view);
    }
}

/// Sets the part of a selectable view's selection `view`'s text shows
/// (`None` or empty clears it).
pub(crate) fn set_area_range(view: &crate::view::NshView, range: Option<(u32, u32)>) {
    let range = range.filter(|(a, b)| a < b);
    let changed = view
        .state()
        .text
        .as_ref()
        .is_some_and(|t| t.area_range.replace(range) != range);
    if changed {
        update_selection_visual(view);
    }
}

/// Clears the surface's selection (a text's or an area's).
pub(crate) fn clear(surface: &crate::surface::Surface) {
    if let Some(view) = surface.selection.get() {
        select(&view, None);
    }
    surface.selection.set(None);
    surface.selection.area.clear(surface);
}

/// The batch is applied: the selection of a text it took out (`gone`) ends
/// with it, not when the view is freed.
pub(crate) fn end_batch(
    surface: &crate::surface::Surface,
    gone: impl Fn(&crate::view::NshView) -> bool,
) {
    if let Some(view) = surface.selection.get().filter(gone) {
        select(&view, None);
        surface.selection.set(None);
    }
}

/// The primary button went down: on `view`'s selectable text at `(x, y)`
/// (view coordinates), or elsewhere (`None`), the `clicks`th click in a
/// row; `over_press` if a press target (a link, `onPress`) is under it.
/// Clears the selection of any other view; on the text, starts selecting
/// (a double click a word, a triple click the paragraph, Shift extends).
#[allow(clippy::too_many_arguments)]
pub(crate) fn selection_down(
    surface: &crate::surface::Surface,
    view: Option<&crate::view::NshView>,
    x: f32,
    y: f32,
    clicks: usize,
    shift: bool,
    over_press: bool,
) {
    let view = view.filter(|v| selectable(&v.state()));
    // A press outside the area that has the selection.
    surface.selection.area.clear(surface);
    if surface.selection.get().as_ref() != view {
        clear(surface);
    }
    let Some(view) = view else { return };
    surface.selection.set(Some(view));
    let (caret, at, text) = {
        let state = view.state();
        let Some(drawn) = &state.text else { return };
        let caret = caret_at(&state, x, y);
        let at = char_at(&state, x, y).unwrap_or(caret);
        (caret, at, drawn.text.clone())
    };
    let range = with_selection(view, |s, _| {
        s.over_press.set(over_press);
        match clicks {
            0 | 1 if shift => {
                // Extends from the end away from the press.
                let anchor = match s.range.get() {
                    Some((a, b)) if caret <= a => (b, b),
                    Some((a, _)) => (a, a),
                    None => (caret, caret),
                };
                s.anchor.set(anchor);
                s.unit.set(Unit::Char);
                s.dragging.set(true);
                Some(extend(&text.text, anchor, caret, Unit::Char))
            }
            0 | 1 => {
                s.anchor.set((caret, caret));
                s.unit.set(Unit::Char);
                s.dragging.set(false);
                None
            }
            n => {
                let unit = if n == 2 { Unit::Word } else { Unit::Paragraph };
                let range = unit_at(&text.text, at, unit);
                s.anchor.set(range);
                s.unit.set(unit);
                s.dragging.set(true);
                Some(range)
            }
        }
    });
    if let Some(range) = range {
        select(view, range);
    }
}

/// The primary button, pressed on `view`'s selectable text, moved by
/// `(dx, dy)` from where it went down, to `(x, y)` (view coordinates).
/// True while the drag selects (past a slop): presses must not fire then.
pub(crate) fn selection_drag(
    view: &crate::view::NshView,
    dx: f32,
    dy: f32,
    x: f32,
    y: f32,
) -> bool {
    let started = with_selection(view, |s, _| {
        if !s.dragging.get() {
            let slop = if s.over_press.get() {
                SELECT_SLOP_PRESS
            } else {
                SELECT_SLOP
            };
            if dx.hypot(dy) <= slop {
                return false;
            }
            s.dragging.set(true);
        }
        true
    });
    if started != Some(true) {
        return false;
    }
    let range = {
        let state = view.state();
        let caret = drag_caret_at(&state, x, y);
        with_selection(view, |s, drawn| {
            extend(&drawn.text.text, s.anchor.get(), caret, s.unit.get())
        })
    };
    if let Some(range) = range {
        select(view, Some(range));
    }
    true
}

/// The primary button, pressed on `view`'s selectable text, went up. True
/// if it ended a selecting drag.
pub(crate) fn selection_up(view: &crate::view::NshView) -> bool {
    with_selection(view, |s, _| s.dragging.replace(false)) == Some(true)
}

/// A key went down: Cmd+C copies the selection, Escape clears it, Cmd+A
/// selects all of the last pressed selectable text, and Shift with an arrow
/// key, Home or End extends the selection of the selectable view last
/// pressed ([`extend_key`]). True if it was handled.
pub(crate) fn selection_key(
    surface: &std::rc::Rc<crate::surface::Surface>,
    event: &objc2_app_kit::NSEvent,
) -> bool {
    use objc2_app_kit::NSEventModifierFlags;
    // A dialog over the selection, or another window, has keys of its own.
    if !selection_in_scope(surface) {
        return false;
    }
    let flags = event.modifierFlags();
    let shortcut = !flags.contains(NSEventModifierFlags::Option)
        && (flags.contains(NSEventModifierFlags::Command)
            || (surface.terminal.get() && flags.contains(NSEventModifierFlags::Control)));
    if let Some((movement, direction)) = extend_key(event)
        && crate::selectable_view::extend_by_key(surface, movement, direction)
    {
        return true;
    }
    match crate::input::shortcut_key(event) {
        Some('c') if shortcut => copy(surface),
        Some('a') if shortcut => select_all(surface),
        // Escape.
        _ if event.keyCode() == 53
            && (surface.selection.with_range().is_some()
                || surface.selection.area.has_selection()) =>
        {
            clear(surface);
            true
        }
        _ => false,
    }
}

/// Whether what was last pressed to select is in the window the key is in,
/// with no dialog over it ([`crate::navigation::focus_scope`]).
fn selection_in_scope(surface: &crate::surface::Surface) -> bool {
    surface
        .selection
        .area
        .view()
        .or_else(|| surface.selection.get())
        .is_some_and(|view| view.is_within(&crate::navigation::focus_scope(surface)))
}

/// How a key extends a selection, as `NSTextView`'s standard key bindings
/// do (the `…AndModifySelection:` actions): Shift+Left / Right by a
/// character, with Option by a word, with Command to the line's edge;
/// Shift+Up / Down by a line, with Option to the paragraph's edge, with
/// Command to the document's, as Shift+Home / End go. `None` for other
/// keys, and with Control (Mission Control's spaces).
fn extend_key(
    event: &objc2_app_kit::NSEvent,
) -> Option<(
    nsh_core::selection::Movement,
    nsh_core::selection::Direction,
)> {
    use nsh_core::selection::{Direction, Movement};
    use objc2_app_kit::NSEventModifierFlags;
    const HOME: u16 = 115;
    const END: u16 = 119;
    const LEFT: u16 = 123;
    const RIGHT: u16 = 124;
    const DOWN: u16 = 125;
    const UP: u16 = 126;
    let flags = event.modifierFlags();
    if !flags.contains(NSEventModifierFlags::Shift) || flags.contains(NSEventModifierFlags::Control)
    {
        return None;
    }
    let command = flags.contains(NSEventModifierFlags::Command);
    let option = flags.contains(NSEventModifierFlags::Option);
    let (code, direction) = match event.keyCode() {
        code @ (HOME | LEFT | UP) => (code, Direction::Backward),
        code @ (END | RIGHT | DOWN) => (code, Direction::Forward),
        _ => return None,
    };
    let movement = match (code, command, option) {
        (HOME | END, false, false) => Movement::Document,
        (LEFT | RIGHT, false, false) => Movement::Character,
        (LEFT | RIGHT, false, true) => Movement::Word,
        (LEFT | RIGHT, true, false) => Movement::LineEdge,
        (UP | DOWN, false, false) => Movement::Line,
        (UP | DOWN, false, true) => Movement::Paragraph,
        (UP | DOWN, true, false) => Movement::Document,
        _ => return None,
    };
    Some((movement, direction))
}

/// Copies the selection to the surface clipboard (the Edit menu's Copy).
/// False if there is none.
pub(crate) fn copy(surface: &crate::surface::Surface) -> bool {
    write_selection(surface, &objc2_app_kit::NSPasteboard::generalPasteboard())
}

/// Puts the selected text on `board` (Copy, the Services menu). False if
/// there is none.
pub(crate) fn write_selection(
    surface: &crate::surface::Surface,
    board: &objc2_app_kit::NSPasteboard,
) -> bool {
    // A selectable view's selection also goes as HTML, keeping its bold,
    // italic and links in a rich text editor.
    let Some((text, html)) = surface.selection.area.copy().or_else(|| {
        surface
            .selection
            .with_range()
            .and_then(|v| selected_text(&v))
            .map(|text| (text, None))
    }) else {
        return false;
    };
    #[cfg(feature = "terminal")]
    if surface.terminal.get() {
        crate::system::write_clipboard(surface, &text);
        return true;
    }
    board.clearContents();
    // SAFETY: immutable AppKit constants.
    let (kind, kind_html) = unsafe {
        (
            objc2_app_kit::NSPasteboardTypeString,
            objc2_app_kit::NSPasteboardTypeHTML,
        )
    };
    board.setString_forType(&objc2_foundation::NSString::from_str(&text), kind);
    if let Some(html) = html {
        board.setString_forType(&objc2_foundation::NSString::from_str(&html), kind_html);
    }
    true
}

/// The selected text of the surface, if any.
pub(crate) fn selection_text(surface: &crate::surface::Surface) -> Option<String> {
    surface.selection.area.text().or_else(|| {
        surface
            .selection
            .with_range()
            .and_then(|v| selected_text(&v))
    })
}

/// Tells AppKit the Services may ask for the selection as plain text
/// (`validRequestorForSendType:returnType:` on the root view). AppKit
/// matches the services against these types when it builds the Services
/// menu and a context menu's service items, so they are registered at
/// launch ([`crate::run_app`]), as `NSTextView` does in `+initialize`,
/// not first as a context menu opens.
pub(crate) fn register_services(app: &objc2_app_kit::NSApplication) {
    use objc2_foundation::NSArray;
    // SAFETY: an immutable AppKit constant.
    let kind = unsafe { objc2_app_kit::NSPasteboardTypeString };
    app.registerServicesMenuSendTypes_returnTypes(&NSArray::from_slice(&[kind]), &NSArray::new());
}

/// A secondary click on selectable text or in a selectable view: the
/// items `NSTextView` shows for read-only text, in its order and AppKit's
/// own words ([`appkit_title`], [`text_view_titles`]): Look Up for
/// selected text; Cut, Copy, Paste (Cut and Paste disabled: nothing here is
/// editable) and Select All; Share… for selected text; and Speech (Start
/// and Stop Speaking). The root view is a Services requestor for the
/// selection (`validRequestorForSendType:returnType:`), and the app menu
/// holds the Services menu ([`crate::chrome`]), so AppKit can add the
/// selection's services (Search With Google, the Services submenu) as it
/// shows the menu. When the selectable view sets `contextMenu`, the app's
/// items replace that menu entirely (none for an empty list); otherwise the
/// system menu is shown alone.
///
/// The menu is about `clicked` only: a selection made elsewhere stays, and
/// is not what Copy, Look Up, Share…, Speech and the services take; Select
/// All selects all of `clicked`; and no key binding of the focused view
/// answers for them, as one does for the Edit menu.
///
/// Translate is not offered: `NSTextView`'s comes from a private framework,
/// and the public translation UI is SwiftUI's only
/// (`translationPresentation`). Returns once the menu closed.
pub(crate) fn context_menu(surface: &crate::surface::Surface, clicked: &crate::view::NshView) {
    use nsh_core::desktop::MenuRole;
    use objc2::{MainThreadMarker, MainThreadOnly, sel};
    use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
    use objc2_foundation::NSString;

    use crate::selection_menu::SelectionMenuTarget;

    // The selectable view, or a text outside one: what the menu acts on,
    // which outlives a text of the view an update replaces meanwhile.
    let area = crate::selectable_view::area_of(clicked);
    let context = area
        .as_ref()
        .and_then(|area| area.state().props().context_menu.clone());
    let clicked = area.as_ref().unwrap_or(clicked);
    let selected = can_copy(surface) && selected_in(surface, clicked);
    if let Some(items) = context {
        if items.is_empty() {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(event) = app.currentEvent() else {
            return;
        };
        let root = crate::input::event_root(surface);
        let mut loads = Vec::new();
        let (menu, target) = crate::chrome::popup_menu(surface, "", &items, &mut loads);
        // Role items have no target and would go to the first responder (a
        // focused field), not the selection.
        let roles = SelectionMenuTarget::new(mtm, selected);
        for item in menu.itemArray().iter() {
            let action = item.action();
            if action == Some(sel!(copy:)) || action == Some(sel!(selectAll:)) {
                // SAFETY: the target answers both actions and outlives the menu.
                unsafe { item.setTarget(Some(&roles)) };
            }
        }
        menu.setAllowsContextMenuPlugIns(selected);
        NSMenu::popUpContextMenu_withEvent_forView(&menu, &event, root.ns());
        drop(loads);
        crate::chrome::dispatch_popup_choice(surface, &target);
        run_selection_role(surface, clicked, roles.chosen());
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let Some(event) = app.currentEvent() else {
        return;
    };
    // An app NSH is embedded in did not start with `run_app`: its types
    // are registered here, from the first context menu on.
    register_services(&app);
    let root = crate::input::event_root(surface);
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    menu.setAllowsContextMenuPlugIns(selected);
    let roles = SelectionMenuTarget::new(mtm, selected);
    let add = |menu: &NSMenu, title: &str, action: objc2::runtime::Sel, enabled: bool| {
        // SAFETY: a new item with a selector its target implements.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::new(),
            )
        };
        if action == sel!(copy:) || action == sel!(selectAll:) {
            // SAFETY: the target answers both actions and outlives the menu.
            unsafe { item.setTarget(Some(&roles)) };
        } else {
            // SAFETY: the root view answers the action and outlives the menu.
            unsafe { item.setTarget(Some(root.ns())) };
        }
        item.setEnabled(enabled);
        menu.addItem(&item);
    };
    let text = selected
        .then(|| selection_text(surface))
        .flatten()
        .filter(|t| !t.trim().is_empty());
    // Look Up (dictionary, Wikipedia, Siri Knowledge), the same panel as
    // Force Click / Ctrl+Cmd+D.
    if let Some(text) = &text {
        add(
            &menu,
            &look_up_title(text, appkit_title),
            sel!(nshLookUp:),
            true,
        );
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    for (role, action, enabled) in [
        (MenuRole::Cut, sel!(cut:), false),
        (MenuRole::Copy, sel!(copy:), selected),
        (MenuRole::Paste, sel!(paste:), false),
        (MenuRole::SelectAll, sel!(selectAll:), true),
    ] {
        add(
            &menu,
            &appkit_title(role.label(), role.label()),
            action,
            enabled,
        );
    }
    let titles = text_view_titles();
    if text.is_some() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add(&menu, &titles.share, sel!(nshShare:), true);
    }
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let speech = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(&titles.speech));
    speech.setAutoenablesItems(false);
    add(
        &speech,
        &titles.start_speaking,
        sel!(startSpeaking:),
        text.is_some(),
    );
    add(
        &speech,
        &titles.stop_speaking,
        sel!(stopSpeaking:),
        is_speaking(),
    );
    // SAFETY: an item without an action, holding the submenu.
    let holder = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&titles.speech),
            None,
            &NSString::new(),
        )
    };
    holder.setSubmenu(Some(&speech));
    menu.addItem(&holder);
    // Returns once the menu closed.
    NSMenu::popUpContextMenu_withEvent_forView(&menu, &event, root.ns());
    run_selection_role(surface, clicked, roles.chosen());
}

/// Does what was chosen in the menu of a secondary click on `target`, a
/// selectable view or a text outside one, unless it went while the menu was
/// open.
fn run_selection_role(
    surface: &crate::surface::Surface,
    target: &crate::view::NshView,
    role: Option<nsh_core::desktop::MenuRole>,
) {
    use nsh_core::desktop::MenuRole;
    if target.try_state().is_none() || !target.in_window() {
        return;
    }
    match role {
        Some(MenuRole::Copy) if selected_in(surface, target) => {
            copy(surface);
        }
        Some(MenuRole::SelectAll) if crate::selectable_view::is_area(target) => {
            surface.selection.area.select_in(surface, target);
        }
        Some(MenuRole::SelectAll) => {
            if surface.selection.get().as_ref() != Some(target) {
                clear(surface);
                surface.selection.set(Some(target));
            }
            select_all(surface);
        }
        _ => {}
    }
}

/// Whether the surface's selection is that of `target`, a selectable view
/// or a text outside one.
fn selected_in(surface: &crate::surface::Surface, target: &crate::view::NshView) -> bool {
    if crate::selectable_view::is_area(target) {
        surface.selection.area.is(target)
    } else {
        surface.selection.get().as_ref() == Some(target)
    }
}

/// The titles of the selection menu's items `MenuCommands` lacks, in the
/// language AppKit shows the app's menus in.
struct TextViewTitles {
    share: String,
    speech: String,
    start_speaking: String,
    stop_speaking: String,
}

/// [`TextViewTitles`] as `NSTextView`'s own menu titles them: Speech and
/// its items from `+[NSTextView defaultMenu]` (found by their actions),
/// Share… from AppKit's `Share` and an ellipsis; English where AppKit has
/// none.
fn text_view_titles() -> TextViewTitles {
    use objc2::{ClassType, msg_send, rc::Retained, sel};
    use objc2_app_kit::{NSMenu, NSTextView};
    let mut titles = TextViewTitles {
        share: format!("{}\u{2026}", appkit_title("Share", "Share")),
        speech: "Speech".to_owned(),
        start_speaking: "Start Speaking".to_owned(),
        stop_speaking: "Stop Speaking".to_owned(),
    };
    if objc2::MainThreadMarker::new().is_none() {
        return titles;
    }
    // SAFETY: `+[NSView defaultMenu]` as NSTextView overrides it, on the
    // main thread; it returns an autoreleased NSMenu or nil.
    let menu: Option<Retained<NSMenu>> = unsafe { msg_send![NSTextView::class(), defaultMenu] };
    let Some(menu) = menu else {
        return titles;
    };
    for item in menu.itemArray().iter() {
        let Some(sub) = item.submenu() else {
            continue;
        };
        let actions: Vec<_> = sub
            .itemArray()
            .iter()
            .map(|i| (i.action(), i.title()))
            .collect();
        if !actions
            .iter()
            .any(|(a, _)| *a == Some(sel!(startSpeaking:)))
        {
            continue;
        }
        titles.speech = item.title().to_string();
        for (action, title) in actions {
            if action == Some(sel!(startSpeaking:)) {
                titles.start_speaking = title.to_string();
            } else if action == Some(sel!(stopSpeaking:)) {
                titles.stop_speaking = title.to_string();
            }
        }
    }
    titles
}

thread_local! {
    /// The synthesizer reading a selection aloud (Speech > Start Speaking),
    /// kept while it speaks.
    static SPEAKER: std::cell::RefCell<Option<objc2::rc::Retained<objc2::runtime::AnyObject>>> =
        const { std::cell::RefCell::new(None) };
    /// The share picker on screen, kept while it shows.
    static SHARE_PICKER: std::cell::RefCell<Option<objc2::rc::Retained<objc2::runtime::AnyObject>>> =
        const { std::cell::RefCell::new(None) };
}

/// Reads `text` aloud with the system voice (`NSSpeechSynthesizer`, which
/// `NSTextView`'s Start Speaking uses), stopping what it was reading.
pub(crate) fn start_speaking(text: &str) {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    stop_speaking();
    let string = objc2_foundation::NSString::from_str(text);
    // SAFETY: AppKit's NSSpeechSynthesizer, made with the default voice
    // (nil) on the main thread; `startSpeakingString:` takes an NSString.
    let speaker: Option<Retained<AnyObject>> = unsafe {
        let new: *mut AnyObject = msg_send![objc2::class!(NSSpeechSynthesizer), alloc];
        let new: *mut AnyObject = msg_send![new, initWithVoice: std::ptr::null::<AnyObject>()];
        Retained::from_raw(new)
    };
    let Some(speaker) = speaker else {
        return;
    };
    // SAFETY: as above.
    let _: bool = unsafe { msg_send![&*speaker, startSpeakingString: &*string] };
    SPEAKER.with_borrow_mut(|s| *s = Some(speaker));
}

/// Stops reading aloud (Speech > Stop Speaking).
pub(crate) fn stop_speaking() {
    use objc2::msg_send;
    if let Some(speaker) = SPEAKER.with_borrow_mut(Option::take) {
        // SAFETY: an NSSpeechSynthesizer kept by [`start_speaking`].
        let _: () = unsafe { msg_send![&*speaker, stopSpeaking] };
    }
}

/// Whether a selection is being read aloud (enables Stop Speaking).
fn is_speaking() -> bool {
    use objc2::msg_send;
    SPEAKER.with_borrow(|s| {
        s.as_ref().is_some_and(|speaker| {
            // SAFETY: an NSSpeechSynthesizer kept by [`start_speaking`].
            unsafe { msg_send![&**speaker, isSpeaking] }
        })
    })
}

/// Shows the system share picker (`NSSharingServicePicker`) for `text` at
/// `at` in `view` (Share… in a selection's context menu).
pub(crate) fn share(view: &objc2_app_kit::NSView, text: &str, at: objc2_foundation::NSPoint) {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::{NSArray, NSRect, NSSize, NSString};
    let string = NSString::from_str(text);
    let items = NSArray::from_slice(&[&*string]);
    // SAFETY: AppKit's NSSharingServicePicker with an array of one NSString,
    // shown on the main thread next to a rect in `view`'s coordinates
    // (NSRectEdgeMinY = 1).
    let picker: Option<Retained<AnyObject>> = unsafe {
        let new: *mut AnyObject = msg_send![objc2::class!(NSSharingServicePicker), alloc];
        let new: *mut AnyObject = msg_send![new, initWithItems: &*items];
        Retained::from_raw(new)
    };
    let Some(picker) = picker else {
        return;
    };
    let rect = NSRect::new(at, NSSize::new(1.0, 1.0));
    // SAFETY: as above.
    let _: () = unsafe {
        msg_send![&*picker, showRelativeToRect: rect, ofView: view, preferredEdge: 1usize]
    };
    SHARE_PICKER.with_borrow_mut(|p| *p = Some(picker));
}

/// The characters of a selection a Look Up title quotes, as many as
/// `NSTextView`'s Look Up quotes.
const LOOK_UP_QUOTED: usize = 30;

/// The Look Up item's title for `text` (trimmed, its first
/// [`LOOK_UP_QUOTED`] characters, then an ellipsis): AppKit's
/// `Look Up “%@”` / `Look Up “%@…”`, which `localize` (key, English) turns
/// into the app's language with the quote where that language puts it
/// (Japanese: `“%@”を調べる`).
fn look_up_title(text: &str, localize: impl Fn(&str, &str) -> String) -> String {
    let text = text.trim();
    let quoted: String = text.chars().take(LOOK_UP_QUOTED).collect();
    // AppKit's keys spell the quotes and the ellipsis as `\U` escapes.
    let (key, english) = if text.chars().count() > LOOK_UP_QUOTED {
        (
            "Look Up \\U201C%@\\U2026\\U201D",
            "Look Up \u{201c}%@\u{2026}\u{201d}",
        )
    } else {
        ("Look Up \\U201C%@\\U201D", "Look Up \u{201c}%@\u{201d}")
    };
    let template = localize(key, english);
    let template = if template.contains("%@") {
        template
    } else {
        english.to_owned()
    };
    template.replacen("%@", &quoted, 1)
}

/// An item title in AppKit's own words: its `MenuCommands` string for
/// `key`, in the language AppKit shows the app's menus in (the app's
/// localizations against the user's languages, as for `NSTextView`'s menu),
/// or `english` where AppKit has none. Only the public `NSBundle` lookup.
pub(crate) fn appkit_title(key: &str, english: &str) -> String {
    use objc2_foundation::{NSBundle, NSString};
    let english = NSString::from_str(english);
    let Some(appkit) = NSBundle::bundleWithIdentifier(&NSString::from_str("com.apple.AppKit"))
    else {
        return english.to_string();
    };
    appkit
        .localizedStringForKey_value_table(
            &NSString::from_str(key),
            Some(&english),
            Some(&NSString::from_str("MenuCommands")),
        )
        .to_string()
}

/// Whether [`copy`] has a selection to copy.
pub(crate) fn can_copy(surface: &crate::surface::Surface) -> bool {
    surface.selection.area.has_selection() || surface.selection.with_range().is_some()
}

/// Selects all of the last pressed selectable text or selectable view (the
/// Edit menu's Select All). False if there is none.
pub(crate) fn select_all(surface: &crate::surface::Surface) -> bool {
    if surface.selection.area.select_all(surface) {
        return true;
    }
    let Some(view) = surface.selection.get() else {
        return false;
    };
    let Some(len) = view.state().text.as_ref().map(|t| t.text.len_utf16()) else {
        return false;
    };
    select(&view, Some((0, len)));
    true
}

/// The text's part of the surface selection, as UTF-16 offsets.
pub(crate) fn selected_range(view: &crate::view::NshView) -> Option<std::ops::Range<u32>> {
    let state = view.try_state()?;
    let text = state.text.as_ref()?;
    let (start, end) = text
        .area_range
        .get()
        .or_else(|| text.selection.as_ref()?.range.get())?;
    Some(start..end)
}

/// The selected text as a copy gives it ([`nsh_core::AttributedText::copied_text`]).
fn selected_text(view: &crate::view::NshView) -> Option<String> {
    let state = view.state();
    let drawn = state.text.as_ref()?;
    let (a, b) = drawn.selection.as_ref()?.range.get()?;
    Some(drawn.text.copied_text(a..b)).filter(|t| !t.is_empty())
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

/// Where the colors of a run's glyphs come from: the drawn text's spans,
/// looked up by character, in stretches of glyphs of one span
/// (`TextEngine::draws_colors_from_text`). The run's own attributes hold no
/// colors, and its boundaries need not be the drawn text's spans'.
struct Stretches<'a> {
    text: &'a AttributedText,
    /// The style of an ellipsis: the last character's that is not an
    /// attachment, whose attributes the token copies ([`Prepared::truncate`]).
    ellipsis: Option<ResolvedTextStyle>,
    /// Each glyph's character (UTF-16 offset), reused from run to run.
    indices: Vec<CFIndex>,
}

impl<'a> Stretches<'a> {
    fn new(text: &'a AttributedText) -> Self {
        let mut last = text.len_utf16().saturating_sub(1);
        while last > 0 && text.attachments.iter().any(|a| a.index == last) {
            last -= 1;
        }
        Self {
            text,
            ellipsis: text.span_at(last).map(|s| s.style),
            indices: Vec::new(),
        }
    }

    /// Calls `f` with each stretch of `run`'s glyphs (a range of them) whose
    /// characters are in one span, and that span's style; nothing for an
    /// attachment's placeholder.
    ///
    /// # Safety
    ///
    /// `run` is a run of a laid out line.
    unsafe fn each(&mut self, run: &CTRun, mut f: impl FnMut(CFRange, &ResolvedTextStyle)) {
        // SAFETY: the run's attribute dictionary, keyed by strings.
        let (count, attributes) = unsafe { (run.glyph_count(), run.attributes()) };
        // SAFETY: as above.
        let attributes: &CFDictionary<CFString, CFType> = unsafe { attributes.cast_unchecked() };
        // SAFETY: an immutable CoreText constant.
        if count <= 0
            || attributes
                .get(unsafe { kCTRunDelegateAttributeName })
                .is_some()
        {
            return;
        }
        let whole = CFRange {
            location: 0,
            length: count,
        };
        if attributes.get(ellipsis_key()).is_some() {
            if let Some(style) = &self.ellipsis {
                f(whole, style);
            }
            return;
        }
        self.indices.clear();
        self.indices.resize(count as usize, 0);
        let buffer = NonNull::new(self.indices.as_mut_ptr()).expect("a buffer");
        // SAFETY: a buffer of one index per glyph.
        unsafe { run.string_indices(whole, buffer) };
        let spans = &self.text.spans;
        let span_of = |index: CFIndex| spans.partition_point(|s| (s.end as CFIndex) <= index);
        let mut emit = |start: usize, end: usize, span: usize| {
            if let Some(span) = spans.get(span) {
                let range = CFRange {
                    location: start as CFIndex,
                    length: (end - start) as CFIndex,
                };
                f(range, &span.style);
            }
        };
        let (mut start, mut span) = (0, span_of(self.indices[0]));
        for (g, &index) in self.indices.iter().enumerate().skip(1) {
            let next = span_of(index);
            if next != span {
                emit(start, g, span);
                (start, span) = (g, next);
            }
        }
        emit(start, self.indices.len(), span);
    }
}

/// Draws a line's glyphs (y-up text space), each in its character's color
/// in the drawn text.
fn draw_glyphs(cx: &CGContext, line: &LaidLine, stretches: &mut Stretches<'_>) {
    let c = Some(cx);
    let mut fill = None;
    // The identity text matrix the text is drawn in, which each run's
    // replaces while it draws.
    let matrix = CGContext::text_matrix(c);
    // SAFETY: the line's own run array (of CTRuns), drawn by glyph ranges
    // within each run; buffers as long as those ranges.
    unsafe {
        let runs = line.line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            stretches.each(run, |range, style| {
                // Nothing of a hidden run is drawn: not its color emoji,
                // which keep their own colors, nor its underline.
                if style.hidden {
                    return;
                }
                if style.color.0 & 0xff == 0 {
                    return;
                }
                if fill != Some(style.color) {
                    fill = Some(style.color);
                    CGContext::set_fill_color_with_color(c, Some(&cg_color(style.color)));
                }
                // `CTRunDraw` draws in the context's text matrix, not its
                // font's: the run's own, which holds a leaning font's shear
                // (`core_text::oblique`). Glyph positions are relative to
                // the line's origin.
                CGContext::set_text_matrix(c, run.text_matrix());
                CGContext::set_text_position(c, line.origin.x, line.origin.y);
                // `antialiased` (`fontSmoothing`, as Safari draws
                // `-webkit-font-smoothing`): the glyphs without the font
                // smoothing that darkens their stems, which the context
                // allows (`raster::paint_into`). Only the glyphs: decoration
                // lines keep the context's smoothing, as in Safari.
                let antialiased = style.font_smoothing == Some(FontSmoothing::Antialiased);
                if antialiased {
                    CGContext::save_g_state(c);
                    CGContext::set_should_smooth_fonts(c, false);
                }
                run.draw(cx, range);
                if antialiased {
                    CGContext::restore_g_state(c);
                }
            });
        }
    }
    CGContext::set_text_matrix(c, matrix);
}

/// A run's stretch of one span, whose decoration lines [`draw_decorations`]
/// draws once it has them all.
struct DecorationPiece {
    /// The span's style, by address: the stretches of a span drawn in
    /// several runs (fonts) side by side make one line.
    span: *const ResolvedTextStyle,
    x: CGFloat,
    width: CGFloat,
    color: CFRetained<CGColor>,
    style: i32,
    thickness: CGFloat,
    /// Where its strikethrough goes (y-up), if drawn.
    strike: Option<CGFloat>,
    under: Option<PieceUnderline>,
}

/// A [`DecorationPiece`]'s underline, as [`line_underlines`] has it.
struct PieceUnderline {
    /// Where it goes (y-up).
    y: CGFloat,
    style: i32,
    thickness: CGFloat,
    /// How much longer it is drawn than the piece (`RunUnderline::extend`).
    extend: CGFloat,
}

/// Draws the decoration lines (y-up text space): strikethroughs and
/// underlines, each stretch of one span in its decoration color.
fn draw_decorations(cx: &CGContext, line: &LaidLine, stretches: &mut Stretches<'_>) {
    let mut pieces = Vec::new();
    // SAFETY: the line's own run array (of CTRuns) and their attribute
    // dictionaries, whose values have the types set by the text engine;
    // glyph ranges within each run and buffers as long.
    unsafe {
        let underlines = line_underlines(&line.line);
        let runs = line.line.glyph_runs();
        for i in 0..runs.count() {
            let run = &*runs.value_at_index(i).cast::<CTRun>();
            let attributes = run.attributes();
            let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
            let strike = attributes.get(strikethrough_key()).is_some();
            let under = underlines.get(i as usize).copied().flatten();
            if !strike && under.is_none() {
                continue;
            }
            let Some(font) = attributes
                .get(kCTFontAttributeName)
                .and_then(|f| f.downcast::<CTFont>().ok())
            else {
                continue;
            };
            // The strikethrough's style and thickness; an underline's
            // come with it.
            let (mut style, mut thickness) = (0, 0.0);
            if let Some(d) = attributes
                .get(decoration_key())
                .and_then(|d| d.downcast::<CFArray>().ok())
            {
                let n = |i: CFIndex| {
                    (*d.value_at_index(i).cast::<CFNumber>())
                        .as_cgfloat()
                        .unwrap_or(0.0)
                };
                style = n(0) as i32;
                thickness = n(1);
            }
            if thickness <= 0.0 {
                thickness = font.underline_thickness().max(1.0);
            }
            // The lines of a shifted run go with its glyphs.
            let shift = attributes
                .get(kCTBaselineOffsetAttributeName)
                .and_then(|n| n.downcast::<CFNumber>().ok())
                .and_then(|n| n.as_cgfloat())
                .unwrap_or(0.0);
            let mut positions = Vec::new();
            // The run's right edge: the stretch that ends there draws its
            // underline on to the next run's (`RunUnderline::extend`).
            let whole = CFRange {
                location: 0,
                length: 0,
            };
            let right = under
                .filter(|u| u.extend > 0.0)
                .and_then(|_| run_visual_span(run, whole, &mut positions))
                .map_or(CGFloat::MAX, |(left, width)| left + width);
            stretches.each(run, |range, span| {
                if span.hidden {
                    return;
                }
                let Some((left, width)) = run_visual_span(run, range, &mut positions) else {
                    return;
                };
                let mut piece = DecorationPiece {
                    span: std::ptr::from_ref(span),
                    x: line.origin.x + left,
                    width,
                    color: cg_color(span.decoration_color.unwrap_or(span.color)),
                    style,
                    thickness,
                    strike: None,
                    under: None,
                };
                if strike {
                    piece.strike = Some(line.origin.y + shift + font.x_height() / 2.0);
                }
                // Below the baseline: the browser's position, or the offset
                // (`line_underlines`).
                if let Some(u) = under {
                    let ends = left + width >= right - 0.5;
                    piece.under = Some(PieceUnderline {
                        y: line.origin.y + u.shift - u.below,
                        style: u.style,
                        thickness: u.thickness,
                        extend: if ends { u.extend } else { 0.0 },
                    });
                }
                pieces.push(piece);
            });
        }
    }
    let edges = |p: &DecorationPiece| {
        let extend = p.under.as_ref().map_or(0.0, |u| u.extend);
        (
            p.span,
            Points(p.x as f32),
            Points((p.x + p.width + extend) as f32),
        )
    };
    nsh_core::decoration_strokes(&pieces, edges, |run, left, right| {
        let extent = (CGFloat::from(left.0), CGFloat::from((right - left).0));
        // The strikethrough's line ends with the text: the underline's
        // `extend` is not its.
        let strike_right = run
            .iter()
            .map(|p| p.x + p.width)
            .fold(CGFloat::MIN, CGFloat::max);
        let strike_extent = (extent.0, strike_right - extent.0);
        for p in run {
            if let Some(y) = p.strike {
                stroke_decoration(
                    cx,
                    &p.color,
                    p.style,
                    p.x,
                    y,
                    p.width,
                    p.thickness,
                    strike_extent,
                );
            }
            if let Some(u) = &p.under {
                let width = p.width + u.extend;
                let at = (p.x, u.y, width, u.thickness);
                stroke_underline(cx, &p.color, u.style, at, extent, &line.line, line.origin);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use nsh_core::{AttributedText, Points, ResolvedTextStyle, Size, TextEngine, VerticalAlign};

    use super::CoreTextEngine;

    #[test]
    fn a_translucent_selection_color_is_drawn_as_written() {
        use nsh_core::Color;
        let tint = |color| {
            super::selection_tint(&AttributedText {
                selection_color: color,
                ..Default::default()
            })
        };
        assert_eq!(tint(Some(Color(0x2563_eb33))), Color(0x2563_eb33));
        // An opaque color is a tint, at about 30%.
        assert_eq!(tint(Some(Color(0x2563_ebff))), Color(0x2563_eb4d));
        assert_eq!(tint(None), Color(0x007a_ff4d));
    }

    #[test]
    fn a_font_stored_by_several_at_once_is_stored_for_each() {
        for round in 0..20u32 {
            let mut data = vec![7u8; 200_000];
            data.extend(std::process::id().to_le_bytes());
            data.extend(round.to_le_bytes());
            let start = std::sync::Barrier::new(8);
            let paths: Vec<_> = std::thread::scope(|scope| {
                let stores: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            super::font_file(&data)
                        })
                    })
                    .collect();
                stores.into_iter().map(|s| s.join().unwrap()).collect()
            });
            for path in &paths {
                let path = path.as_ref().expect("the font is stored");
                assert!(std::fs::read(path).unwrap() == data, "a font cut short");
            }
            let _ = std::fs::remove_file(paths[0].as_ref().unwrap());
        }
    }

    #[test]
    fn batch_prepared_texts_measure_as_texts_prepared_alone() {
        let engine = CoreTextEngine::default();
        let texts: Vec<AttributedText> = (0..64)
            .map(|i| {
                let mut t = AttributedText::default();
                let size = Points(12.0 + (i % 5) as f32);
                let weight = if i % 3 == 0 { 700 } else { 400 };
                t.push(
                    &format!("Row {i}: the quick brown fox jumps over the lazy dog"),
                    ResolvedTextStyle {
                        font_size: size,
                        font_weight: weight,
                        ..Default::default()
                    },
                );
                t
            })
            .collect();
        let alignments = nsh_core::AttachmentAlignments::default();
        let options = nsh_core::TextOptions::default();
        let requests: Vec<_> = texts
            .iter()
            .map(|text| nsh_core::PrepareRequest {
                text,
                alignments: &alignments,
                options: &options,
            })
            .collect();
        // Past `PREPARE_BATCH_MIN`, so the batch is split over threads where
        // the machine has more than one core.
        let together = engine.prepare_batch(&requests);
        assert_eq!(together.len(), texts.len());
        for (prepared, text) in together.iter().zip(&texts) {
            let alone = engine.prepare(text);
            for width in [None, Some(Points(120.0)), Some(Points(300.0))] {
                assert_eq!(
                    engine.measure(prepared, width),
                    engine.measure(&alone, width),
                    "{:?} at {width:?}",
                    text.text
                );
            }
        }
    }

    #[test]
    fn baseline_shift_grows_the_line_of_a_shifted_run() {
        let engine = CoreTextEngine::default();
        let height = |shift: f32, line_height: f32| {
            let base = ResolvedTextStyle {
                font_size: Points(14.0),
                line_height: Points(line_height),
                ..Default::default()
            };
            let mut text = AttributedText::default();
            text.push("x", base);
            text.push(
                "2",
                ResolvedTextStyle {
                    font_size: Points(10.0),
                    baseline_shift: Points(shift),
                    ..base
                },
            );
            text.push("y", base);
            engine.measure(&engine.prepare(&text), None).height.0
        };
        let flat = height(0.0, 0.0);
        // Raised past the 14 pt text's ascent, or lowered past its
        // descent: the line holds the shifted glyphs.
        assert!(
            height(12.0, 0.0) >= flat + 7.0,
            "{flat} {}",
            height(12.0, 0.0)
        );
        assert!(
            height(-9.0, 0.0) >= flat + 5.0,
            "{flat} {}",
            height(-9.0, 0.0)
        );
        // A superscript's shift keeps a 10 pt run inside the line.
        assert_eq!(height(4.0, 0.0), flat);
        // A fixed line height holds what fits and grows for what does not,
        // as for attachments.
        assert_eq!(height(4.0, 24.0), 24.0);
        assert!(height(20.0, 24.0) > 24.0, "{}", height(20.0, 24.0));
    }

    #[test]
    fn padding_glued_to_its_span_wraps_with_it() {
        // `aaaa <Text paddingHorizontal=30>bbbb</Text> cc` as the core
        // builds it: the padding's empty attachments, glued to the span's
        // characters by word joiners.
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            ..Default::default()
        };
        let pad = Size {
            width: Points(30.0),
            height: Points::ZERO,
        };
        let mut text = AttributedText::default();
        text.push("aaaa ", style);
        text.push_attachment(pad, style);
        text.push("\u{2060}bbbb\u{2060}", style);
        text.push_attachment(pad, style);
        text.push(" cc", style);
        let prepared = engine.prepare(&text);
        let mut word = AttributedText::default();
        word.push("bbbb", style);
        let word = engine.measure(&engine.prepare(&word), None).width;
        // Room for the padded span, not for the words before it too.
        let width = word + Points(64.0);
        let size = engine.measure(&prepared, Some(width));
        let lines = engine.lines(&engine.layout(&prepared, size));
        let starts: Vec<u32> = lines.iter().map(|l| l.start).collect();
        // The padding at the span's start goes to the next line with it,
        // and the one at its end stays there: the line breaks after it.
        assert_eq!(starts, [0, 5, 14], "{lines:?}");
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn explicit_features_change_ligature_measurement() {
        let engine = CoreTextEngine::default();
        // Pacifico's GSUB substitutes ff with a narrower ligature.
        // Unlike a system font, this OFL fixture is identical on every host.
        let font = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery/fonts/Pacifico-Regular.ttf"),
        )
        .expect("OFL font fixture");
        engine.register_font(&font).unwrap();
        let width = |settings| {
            let mut text = AttributedText::default();
            text.push(
                "office ffi office ffi",
                ResolvedTextStyle {
                    font_family: Some(nsh_core::FontFamily::new("Pacifico")),
                    font_size: Points(48.0),
                    font_feature_settings: nsh_core::FontFeatureSettings::parse(settings).unwrap(),
                    ..Default::default()
                },
            );
            engine.measure(&engine.prepare(&text), None).width.0
        };
        let default = width("normal");
        let enabled = width("'liga' on");
        let disabled = width("'liga' 0");
        assert!(
            disabled > enabled + 0.1,
            "enabled {enabled}, disabled {disabled}"
        );
        assert_eq!(default, enabled);
        assert_eq!(width("'liga' on"), enabled);
        assert_eq!(width("'liga' 0"), disabled);
        assert_eq!(width("normal"), default);
    }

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
    fn full_width_feature_changes_measurement_and_resets() {
        let engine = CoreTextEngine::default();
        let width = |settings| {
            let mut text = AttributedText::default();
            text.push(
                "Hello",
                ResolvedTextStyle {
                    font_family: Some(nsh_core::FontFamily::new("Hiragino Sans")),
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
                    font_family: Some(nsh_core::FontFamily::new("Times New Roman")),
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

    #[test]
    fn measurement_preserves_a_leading_bom() {
        let engine = CoreTextEngine::default();
        for content in [
            "",
            "Hello",
            "\u{feff}",
            "\u{feff}Hello",
            "\u{feff}中文 👩‍💻",
            "\u{feff}\u{feff}text",
        ] {
            let mut text = AttributedText::default();
            text.push(content, ResolvedTextStyle::default());
            text.push(
                " tail",
                ResolvedTextStyle {
                    font_weight: 700,
                    ..Default::default()
                },
            );
            text.push_attachment(
                Size::new(Points(12.0), Points(10.0)),
                ResolvedTextStyle::default(),
            );
            let string = engine.attributed_string(&text, &Default::default(), None);
            assert_eq!(
                super::CFAttributedString::length(&string) as usize,
                text.text.encode_utf16().count()
            );
            assert_eq!(
                super::CFAttributedString::string(&string)
                    .unwrap()
                    .to_string(),
                text.text
            );
            let prepared = engine.prepare(&text);
            let size = engine.measure(&prepared, Some(Points(320.0)));
            assert!(size.width.0.is_finite() && size.height.0 > 0.0);
            let layout = engine.layout(&prepared, size);
            assert!(!engine.lines(&layout).is_empty());
        }
    }

    /// CSS's `text-indent`: CoreText starts the first line of each
    /// paragraph `indent` in from the leading edge.
    #[test]
    fn text_indent_starts_each_paragraphs_first_line_in() {
        use nsh_core::TextOptions;
        let engine = CoreTextEngine::default();
        let mut text = AttributedText::default();
        text.push(
            "one two three four five six seven eight nine ten\
             \nsecond paragraph starts here too",
            ResolvedTextStyle {
                font_size: Points(16.0),
                ..Default::default()
            },
        );
        let width = Points(220.0);
        let lines = |indent: f32| {
            let options = TextOptions::default().indent(Points(indent));
            let prepared = engine.prepare_with(&text, &Default::default(), &options);
            let size = engine.measure(&prepared, Some(width));
            let layout = engine.layout(&prepared, size);
            let layout = layout
                .downcast::<super::CoreTextLayout>()
                .expect("a CoreText layout");
            (
                layout
                    .lines
                    .iter()
                    .map(|line| line.origin.x)
                    .collect::<Vec<_>>(),
                layout
                    .lines
                    .iter()
                    // SAFETY: a valid line.
                    .map(|line| unsafe { line.line.string_range() }.location)
                    .collect::<Vec<_>>(),
            )
        };
        let (plain, _) = lines(0.0);
        let (indented, starts) = lines(48.0);
        assert!(plain[0].abs() < 0.5, "flush left by default");
        assert!(
            (indented[0] - 48.0).abs() < 0.5,
            "the first line starts 48 in: {indented:?}"
        );
        // A measure counts the indent in, as the box the text draws in
        // has to hold it.
        let measured = |indent: f32| {
            let options = TextOptions::default().indent(Points(indent));
            let prepared = engine.prepare_with(&text, &Default::default(), &options);
            engine.measure(&prepared, None).width.0
        };
        assert!(
            (measured(48.0) - measured(0.0) - 48.0).abs() < 0.5,
            "{} wide indented, {} flush",
            measured(48.0),
            measured(0.0)
        );
        // The paragraph after the break starts in too.
        let second = text.text.find('\n').map_or(0, |at| at as isize + 1);
        let at = starts
            .iter()
            .position(|start| *start >= second)
            .expect("a second paragraph");
        assert!(
            (indented[at] - 48.0).abs() < 0.5,
            "the second paragraph's first line starts 48 in: {indented:?}"
        );
        // A negative one is no indent: the first line keeps its edge.
        let (hanging, _) = lines(-48.0);
        assert!(
            hanging[0].abs() < 0.5,
            "a negative indent does not hang the first line: {hanging:?}"
        );
    }

    /// A `fontFamily` list sets text in the first family the Mac has, the
    /// others it has its fallbacks for characters the first lacks; a list
    /// of families it has none of is the system font.
    #[test]
    fn a_family_list_sets_text_in_its_first_installed_family() {
        use objc2_core_foundation::CFArray;
        let style = |family: &str| ResolvedTextStyle {
            font_size: Points(14.0),
            font_family: Some(nsh_core::FontFamily::new(family)),
            ..ResolvedTextStyle::default()
        };
        let font = super::make_font(&style("No Such Family, Menlo, 'Courier', sans-serif"));
        // SAFETY: valid fonts and descriptors.
        unsafe {
            assert_eq!(font.family_name().to_string(), "Menlo");
            let cascade = font
                .font_descriptor()
                .attribute(super::kCTFontCascadeListAttribute)
                .and_then(|list| list.downcast::<CFArray>().ok())
                .expect("a cascade list");
            assert_eq!(cascade.len(), 2);
            let missing = super::make_font(&style("No Such Family, Nor This"));
            assert_ne!(missing.family_name().to_string(), "No Such Family");
            let single = super::make_font(&style("Menlo"));
            assert!(
                single
                    .font_descriptor()
                    .attribute(super::kCTFontCascadeListAttribute)
                    .is_none()
            );
        }

        // Canvas / measure_text parses CSS font shorthands with missing primary
        // families ("SF Mono, Menlo, PingFang SC") into the exact same resolved
        // primary face and cascade list as drawn text rows.
        let engine = super::CoreTextEngine::default();
        let stack = "No Such Family, SF Mono, Menlo, PingFang SC";
        let css = format!("13px {}", nsh_core::css_font_families(stack));
        let canvas_font = nsh_core::canvas::CanvasFont::parse(&css).expect("valid CSS font");
        let sample = "Mixed 中英文 test 测试 editor 光标 123456";
        let mut drawn = AttributedText {
            no_wrap: true,
            max_lines: 1,
            ..Default::default()
        };
        drawn.push(
            sample,
            ResolvedTextStyle {
                font_size: Points(13.0),
                font_family: Some(nsh_core::FontFamily::new(stack)),
                ..ResolvedTextStyle::default()
            },
        );
        let rendered = engine.measure(&engine.prepare(&drawn), None).width.0;
        let summed: f32 = sample
            .chars()
            .map(|c| {
                nsh_core::canvas::measure_line(&engine, &canvas_font, &c.to_string().repeat(64)).0
                    / 64.0
            })
            .sum();
        assert!(
            (summed - rendered).abs() < 0.5,
            "summed={summed:.2}, rendered={rendered:.2}"
        );
    }

    /// Italic text without an italic face leans by CSS's oblique angle, as
    /// browsers and Android draw it: in a family that has none, and in the
    /// fonts the system font's italic face falls back to (CJK). Upright
    /// text and text in an italic face keep their fonts' own shapes.
    #[test]
    fn italic_text_without_an_italic_face_leans() {
        use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
        use objc2_core_text::{CTFont, CTFontSymbolicTraits, CTRun};
        let style = |italic: bool, family: Option<&str>| ResolvedTextStyle {
            font_size: Points(16.0),
            italic,
            font_family: family.map(nsh_core::FontFamily::new),
            ..ResolvedTextStyle::default()
        };
        let mut text = AttributedText::default();
        text.push("正体 ", style(false, None));
        text.push("Italic 斜体", style(true, None));
        text.push(" 苹方", style(true, Some("PingFang SC")));
        let engine = CoreTextEngine::default();
        let prepared = engine.prepare(&text);
        let layout = engine.layout(&prepared, engine.measure(&prepared, None));
        let layout = layout
            .downcast::<super::CoreTextLayout>()
            .expect("a CoreText layout");
        // The font each character (UTF-16 unit) is typeset in.
        let mut fonts: Vec<Option<CFRetained<CTFont>>> =
            vec![None; text.text.encode_utf16().count()];
        for line in &layout.lines {
            // SAFETY: the line's own run array (of CTRuns) and attribute
            // dictionaries, whose font values are CTFonts.
            unsafe {
                let runs = line.line.glyph_runs();
                for i in 0..runs.count() {
                    let run = &*runs.value_at_index(i).cast::<CTRun>();
                    let attributes = run.attributes();
                    let attributes: &CFDictionary<CFString, CFType> = attributes.cast_unchecked();
                    let font = attributes
                        .get(super::kCTFontAttributeName)
                        .and_then(|f| f.downcast::<CTFont>().ok());
                    let range = run.string_range();
                    for at in range.location..range.location + range.length {
                        fonts[at as usize] = font.clone();
                    }
                }
            }
        }
        // The shear and the italic trait of the font of character `c`.
        let shape = |c: char| {
            let at: usize = text
                .text
                .chars()
                .take_while(|&x| x != c)
                .map(char::len_utf16)
                .sum();
            let font = fonts[at].as_ref().expect("typeset");
            // SAFETY: a valid font.
            unsafe {
                (
                    font.matrix().c,
                    font.symbolic_traits()
                        .contains(CTFontSymbolicTraits::TraitItalic),
                )
            }
        };
        let lean = 14_f64.to_radians().tan();
        assert_eq!(shape('正'), (0.0, false), "upright CJK");
        assert_eq!(shape('I'), (0.0, true), "the system font's italic face");
        let (c, _) = shape('斜');
        assert!(
            (c - lean).abs() < 1e-9,
            "CJK the italic face falls back to: {c}"
        );
        let (c, _) = shape('苹');
        assert!(
            (c - lean).abs() < 1e-9,
            "a family without an italic face: {c}"
        );
    }

    /// An italic family list takes each family's italic face. A fallback
    /// family without one stays upright in the cascade list, where CoreText
    /// would ignore a lean, and its runs lean when typeset.
    #[test]
    fn an_italic_family_list_takes_each_familys_italic_face() {
        use objc2_core_foundation::{CFArray, CFIndex};
        use objc2_core_text::{CTFont, CTFontDescriptor, CTFontSymbolicTraits};
        let italic = |family: &str| ResolvedTextStyle {
            font_size: Points(14.0),
            italic: true,
            font_family: Some(nsh_core::FontFamily::new(family)),
            ..ResolvedTextStyle::default()
        };
        // The family and whether it is an italic face, of the first font
        // and of each one in its cascade list.
        let faces = |family: &str| {
            let font = super::make_font(&italic(family));
            let face = |font: &CTFont| {
                // SAFETY: a valid font.
                unsafe {
                    (
                        font.family_name().to_string(),
                        font.symbolic_traits()
                            .contains(CTFontSymbolicTraits::TraitItalic),
                    )
                }
            };
            // SAFETY: a valid font; its cascade list holds font descriptors.
            unsafe {
                let list = font
                    .font_descriptor()
                    .attribute(super::kCTFontCascadeListAttribute)
                    .and_then(|list| list.downcast::<CFArray>().ok())
                    .expect("a cascade list");
                let cascade: Vec<_> = (0..list.len() as CFIndex)
                    .map(|i| {
                        let descriptor = &*list.value_at_index(i).cast::<CTFontDescriptor>();
                        face(&CTFont::with_font_descriptor(
                            descriptor,
                            14.0,
                            std::ptr::null(),
                        ))
                    })
                    .collect();
                (face(&font), cascade)
            }
        };
        let (first, cascade) = faces("Menlo, Helvetica");
        assert_eq!(first, ("Menlo".to_owned(), true));
        assert_eq!(cascade, [("Helvetica".to_owned(), true)]);
        let (_, cascade) = faces("Menlo, PingFang SC");
        assert_eq!(cascade, [("PingFang SC".to_owned(), false)]);
    }

    /// Showing words of a long paragraph or recoloring them draws again
    /// only their lines, across the box; anything else that changed draws
    /// all of it.
    #[test]
    fn recolored_words_damage_only_their_lines() {
        use nsh_core::{Bounds, Point, canvas::Damage};
        let style = ResolvedTextStyle {
            font_size: Points(16.0),
            ..ResolvedTextStyle::default()
        };
        let red = ResolvedTextStyle {
            color: nsh_core::Color(0xff00_00ff),
            ..style
        };
        let hidden = ResolvedTextStyle {
            color: nsh_core::Color::TRANSPARENT,
            hidden: true,
            ..style
        };
        // 60 words, those from `shown` on hidden; `red` recolors one.
        let words = |shown: usize, recolored: Option<usize>| {
            let mut text = AttributedText::default();
            for i in 0..60 {
                let s = if Some(i) == recolored {
                    red
                } else if i >= shown {
                    hidden
                } else {
                    style
                };
                text.push(&format!("word{i:02} "), s);
            }
            text
        };
        let engine = CoreTextEngine::default();
        let typeset = words(30, None);
        let prepared = engine.prepare(&typeset);
        let size = engine.measure(&prepared, Some(Points(200.0)));
        let layout = engine.layout(&prepared, size);
        let layout = layout
            .downcast::<super::CoreTextLayout>()
            .expect("CoreText");
        assert!(layout.lines.len() >= 10, "{} lines", layout.lines.len());
        let content = Bounds::new(Point::new(Points(4.0), Points(10.0)), size);
        let damage = |old: &AttributedText, new: &AttributedText| {
            super::recolored_damage(old, new, layout, content, 220.0)
        };
        // Where the line holding character `at` stands in the view.
        let line_of = |at: u32| {
            let line = layout
                .lines
                .iter()
                .map(|l| super::LineBox::of(layout, l))
                .find(|l| l.start as u32 <= at && at < l.end as u32)
                .expect("a line");
            (10.0 + line.top as f32, 10.0 + line.bottom as f32)
        };
        let char_of = |word: u32| word * 7;
        let covers = |damage: Damage, word: u32| {
            let Damage::Rect(r) = damage else {
                panic!("{damage:?}")
            };
            let (top, bottom) = line_of(char_of(word));
            r.origin.y.0 <= top && bottom <= r.origin.y.0 + r.size.height.0
        };
        let misses = |damage: Damage, word: u32| {
            let Damage::Rect(r) = damage else {
                panic!("{damage:?}")
            };
            let (top, bottom) = line_of(char_of(word));
            bottom <= r.origin.y.0 || r.origin.y.0 + r.size.height.0 <= top
        };
        // The next word starts showing: its line, not the paragraph.
        let started = words(31, None);
        let next = damage(&typeset, &started);
        assert!(
            covers(next, 30) && misses(next, 0) && misses(next, 59),
            "{next:?}"
        );
        let Damage::Rect(r) = next else {
            unreachable!()
        };
        assert_eq!((r.origin.x.0, r.size.width.0), (0.0, 220.0));
        assert!(r.size.height.0 < size.height.0 / 4.0, "{r:?} of {size:?}");
        // One recolored at the top: the top line.
        let top = damage(&typeset, &words(30, Some(0)));
        assert!(covers(top, 0) && misses(top, 30), "{top:?}");
        // Two apart: everything between them too, in one rect.
        let both = damage(&typeset, &words(31, Some(0)));
        assert!(
            covers(both, 0) && covers(both, 15) && covers(both, 30),
            "{both:?}"
        );
        // Nothing drawn otherwise; anything but colors changed.
        assert_eq!(damage(&typeset, &typeset.clone()), Damage::None);
        let mut bold = words(30, None);
        bold.spans[0].style.font_weight = 700;
        assert_eq!(damage(&typeset, &bold), Damage::All);
        // An underline far below the glyphs reaches into the rect.
        let underlined = |shown| {
            let mut text = words(shown, None);
            for span in &mut text.spans {
                span.style.decoration.underline = true;
                span.style.underline_offset = Some(Points(12.0));
            }
            text
        };
        let plain = next;
        let lined = damage(&underlined(30), &underlined(31));
        let (Damage::Rect(plain), Damage::Rect(lined)) = (plain, lined) else {
            panic!("{lined:?}")
        };
        assert!(
            lined.origin.y.0 + lined.size.height.0 >= plain.origin.y.0 + plain.size.height.0 + 12.0,
            "{lined:?} {plain:?}"
        );
    }

    /// `fontSmoothing`, as Safari draws `-webkit-font-smoothing`:
    /// `antialiased` leaves out the font smoothing that darkens the stems,
    /// unset draws as `auto`, and a span sets it for its glyphs alone.
    #[test]
    fn font_smoothing_antialiased_lightens_the_glyphs() {
        use nsh_core::FontSmoothing;
        use objc2_core_foundation::{CGAffineTransform, CGFloat};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
            CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
        };
        let default_style = ResolvedTextStyle {
            font_size: Points(24.0),
            ..ResolvedTextStyle::default()
        };
        let style = |font_smoothing| ResolvedTextStyle {
            font_smoothing: Some(font_smoothing),
            ..default_style
        };
        // The summed coverage of what `text` draws, and how many pixels it
        // covers only partly.
        let draw = |text: &AttributedText| -> (u64, usize) {
            let engine = CoreTextEngine::default();
            let prepared = engine.prepare(text);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let layout = layout
                .downcast::<super::CoreTextLayout>()
                .expect("CoreText");
            let (w, h) = (
                size.width.0.ceil() as usize + 4,
                size.height.0.ceil() as usize + 4,
            );
            // SAFETY: a constant of CoreGraphics; CoreGraphics allocates the
            // pixels (null data) and frees them with the context.
            let cx = unsafe {
                let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).expect("sRGB");
                CGBitmapContextCreate(
                    std::ptr::null_mut(),
                    w,
                    h,
                    8,
                    w * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }
            .expect("a bitmap context");
            // As the rasters draw texts (`raster::paint_into`).
            CGContext::set_allows_font_smoothing(Some(&cx), true);
            CGContext::set_should_smooth_fonts(Some(&cx), true);
            CGContext::set_text_matrix(
                Some(&cx),
                CGAffineTransform {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: 1.0,
                    tx: 0.0,
                    ty: 0.0,
                },
            );
            CGContext::translate_ctm(Some(&cx), 2.0, 2.0 as CGFloat);
            let mut stretches = super::Stretches::new(text);
            for line in &layout.lines {
                super::draw_glyphs(&cx, line, &mut stretches);
            }
            let stride = CGBitmapContextGetBytesPerRow(Some(&cx));
            // SAFETY: the context's `stride * h` bytes, which it keeps.
            let pixels = unsafe {
                std::slice::from_raw_parts(
                    CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                    stride * h,
                )
            };
            let alphas = (0..h).flat_map(|y| (0..w).map(move |x| pixels[y * stride + x * 4 + 3]));
            alphas.fold((0, 0), |(sum, partial), a| {
                (sum + u64::from(a), partial + usize::from(a > 0 && a < 255))
            })
        };
        let text = |style| {
            let mut text = AttributedText::default();
            text.push("Hamburgefonstiv", style);
            text
        };
        let (smoothed, smoothed_partial) = draw(&text(style(FontSmoothing::Auto)));
        let (antialiased, partial) = draw(&text(style(FontSmoothing::Antialiased)));
        assert_eq!(draw(&text(default_style)), (smoothed, smoothed_partial));
        assert!(antialiased < smoothed, "{antialiased} < {smoothed}");
        assert!(partial > 0);
        // A span's own: the smoothed half draws as it does alone.
        let mut mixed = AttributedText::default();
        mixed.push("Hamburgefonstiv", style(FontSmoothing::Antialiased));
        mixed.push("Hamburgefonstiv", style(FontSmoothing::Auto));
        let mut both = AttributedText::default();
        both.push("Hamburgefonstiv", style(FontSmoothing::Antialiased));
        both.push("Hamburgefonstiv", style(FontSmoothing::Antialiased));
        assert!(draw(&mixed).0 > draw(&both).0);
    }

    /// The alpha of `text` painted at 2x into a content layer as its view
    /// draws it: as wide as the text, as tall as its box and
    /// `underline_overflow` more, top down, row by row; and the box's
    /// bottom (pixels).
    fn painted(text: &AttributedText) -> (Vec<Vec<u8>>, usize) {
        use objc2_core_foundation::{CGAffineTransform, CGFloat};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
            CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
        };
        let engine = CoreTextEngine::default();
        let prepared = engine.prepare(text);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let below = super::underline_overflow(&layout);
        let laid = layout
            .downcast::<super::CoreTextLayout>()
            .expect("CoreText");
        let scale = 2.0;
        let (w, frame) = (size.width.0.ceil() as CGFloat, size.height.0 as CGFloat);
        let (pw, ph) = (
            (w * scale) as usize,
            ((frame + below) * scale).ceil() as usize,
        );
        // SAFETY: a constant of CoreGraphics; CoreGraphics allocates the
        // pixels (null data) and frees them with the context.
        let cx = unsafe {
            let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).expect("sRGB");
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                pw,
                ph,
                8,
                pw * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
        }
        .expect("a bitmap context");
        // Top down in points, as `drawLayer:inContext:` hands it.
        let c = Some(&*cx);
        CGContext::translate_ctm(c, 0.0, ph as CGFloat);
        CGContext::scale_ctm(c, scale, -scale);
        CGContext::set_text_matrix(
            c,
            CGAffineTransform {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            },
        );
        let content = nsh_core::Bounds::new(nsh_core::Point::default(), size);
        super::paint(&cx, text, laid, content, None, None);
        let stride = CGBitmapContextGetBytesPerRow(c);
        // SAFETY: the context's `stride * ph` bytes, which it keeps.
        let pixels = unsafe {
            std::slice::from_raw_parts(CGBitmapContextGetData(c).cast::<u8>(), stride * ph)
        };
        // The bitmap's first row is its top.
        let rows = (0..ph)
            .map(|y| (0..pw).map(|x| pixels[y * stride + x * 4 + 3]).collect())
            .collect();
        (rows, (frame * scale).ceil() as usize)
    }

    fn underlined(text: &str, size: f32, underline: bool) -> AttributedText {
        let mut attributed = AttributedText::default();
        attributed.push(
            text,
            ResolvedTextStyle {
                font_size: Points(size),
                color: nsh_core::Color(0x0000_00ff),
                decoration: nsh_core::TextDecoration {
                    underline,
                    line_through: false,
                },
                ..ResolvedTextStyle::default()
            },
        );
        attributed
    }

    /// The rows of `rows` inked across most of the text: an underline's.
    fn line_rows(rows: &[Vec<u8>]) -> Vec<usize> {
        (0..rows.len())
            .filter(|&y| rows[y].iter().filter(|&&a| a > 128).count() > rows[y].len() * 3 / 4)
            .collect()
    }

    /// A default underline sits where the browser puts it and breaks where
    /// the descenders cross it, as browsers draw it: under the `g` of
    /// `mmmmgmmmm` the line's rows have a gap, under the `m`s none.
    #[test]
    fn an_underline_breaks_around_the_descenders() {
        for size in [13.0, 28.0] {
            let (rows, _) = painted(&underlined("mmmmgmmmm", size, true));
            let line = line_rows(&rows);
            assert!(!line.is_empty(), "{size}: an underline is drawn");
            let inked = |x: usize| line.iter().any(|&y| rows[y][x] > 128);
            let first = (0..rows[0].len()).find(|&x| inked(x)).expect("inked");
            let last = (0..rows[0].len()).rfind(|&x| inked(x)).expect("inked");
            let gaps = (first..=last).filter(|&x| !inked(x)).count();
            assert!(gaps > 0, "{size}: the line breaks at the descenders");
            assert!(
                gaps < (last - first) / 2,
                "{size}: {gaps} of {first}..{last}"
            );
        }
    }

    /// `中文 name` in English: CoreText draws `中文 ` in a fallback font
    /// and leaves room before `name` that no run's bounds hold; the
    /// underline runs through it, one line at one height.
    #[test]
    fn an_underline_runs_on_across_a_fallback_font() {
        let mut text = underlined("中文 name", 20.0, true);
        text.locale = nsh_core::platform::Locale::parse("en-US");
        let (rows, _) = painted(&text);
        let line = line_rows(&rows);
        assert!(!line.is_empty(), "an underline is drawn");
        // Every column under the text is inked on the line's rows, from
        // the first inked column to the last.
        let inked = |x: usize| line.iter().any(|&y| rows[y][x] > 128);
        let first = (0..rows[0].len()).find(|&x| inked(x)).expect("inked");
        let last = (0..rows[0].len()).rfind(|&x| inked(x)).expect("inked");
        let gaps: Vec<usize> = (first..=last).filter(|&x| !inked(x)).collect();
        assert!(gaps.is_empty(), "gaps at {gaps:?}");
        assert!(last - first > rows[0].len() * 9 / 10, "{first}..{last}");
    }

    /// A layout typeset for one text draws another that differs only in
    /// its colors, spans split elsewhere, in that text's colors: glyphs and
    /// CoreText's underlines (`TextEngine::draws_colors_from_text`).
    #[test]
    fn a_layout_draws_the_colors_of_the_text_it_is_drawn_with() {
        use objc2_core_foundation::{CGAffineTransform, CGFloat};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
            CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
        };
        let style = |color: u32| ResolvedTextStyle {
            font_size: Points(24.0),
            color: nsh_core::Color(color),
            decoration: nsh_core::TextDecoration {
                underline: true,
                line_through: false,
            },
            ..ResolvedTextStyle::default()
        };
        let mut typeset = AttributedText::default();
        typeset.push("MM MM", style(0xff00_00ff));
        let mut drawn = AttributedText::default();
        drawn.push("MM ", style(0x00ff_00ff));
        drawn.push("MM", style(0x0000_ffff));
        let engine = CoreTextEngine::default();
        let prepared = engine.prepare(&typeset);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let layout = layout
            .downcast::<super::CoreTextLayout>()
            .expect("CoreText");
        let (w, h) = (
            size.width.0.ceil() as usize + 4,
            size.height.0.ceil() as usize + 4,
        );
        // SAFETY: a constant of CoreGraphics; CoreGraphics allocates the
        // pixels (null data) and frees them with the context.
        let cx = unsafe {
            let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).expect("sRGB");
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
        }
        .expect("a bitmap context");
        // The bitmap is y up, as CoreText draws.
        CGContext::set_text_matrix(
            Some(&cx),
            CGAffineTransform {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            },
        );
        CGContext::translate_ctm(Some(&cx), 2.0, 2.0 as CGFloat);
        let mut stretches = super::Stretches::new(&drawn);
        for line in &layout.lines {
            super::draw_glyphs(&cx, line, &mut stretches);
            if layout.strikethrough {
                super::draw_decorations(&cx, line, &mut stretches);
            }
        }
        let stride = CGBitmapContextGetBytesPerRow(Some(&cx));
        // SAFETY: the context's `stride * h` bytes, which it keeps.
        let pixels = unsafe {
            std::slice::from_raw_parts(CGBitmapContextGetData(Some(&cx)).cast::<u8>(), stride * h)
        };
        // The columns of strongly red, green and blue pixels.
        let mut columns = [Vec::new(), Vec::new(), Vec::new()];
        for y in 0..h {
            for x in 0..w {
                let p = &pixels[y * stride + x * 4..][..4];
                if p[3] < 200 {
                    continue;
                }
                if let Some(c) = (0..3).find(|&c| p[c] > 200 && (0..3).all(|o| o == c || p[o] < 60))
                {
                    columns[c].push(x);
                }
            }
        }
        let [red, green, blue] = columns;
        assert!(red.is_empty(), "nothing in the typeset color");
        assert!(!green.is_empty() && !blue.is_empty());
        let (green_right, blue_left) = (
            green.iter().max().copied().unwrap_or(0),
            blue.iter().min().copied().unwrap_or(0),
        );
        assert!(green_right < blue_left, "{green_right} {blue_left}");
    }

    /// A dashed underline starts and ends with a whole dash, its gaps
    /// evened out over its length, and the runs of a span in two fonts
    /// (标普 in a CJK font, 500 in the system font) make one line, whose
    /// dashes run on across them (`nsh_core::DecorationDashes`): its last
    /// dash was cut short where each run ended.
    #[test]
    fn a_dashed_underline_starts_and_ends_with_whole_dashes() {
        use objc2_core_foundation::{CGAffineTransform, CGFloat};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
            CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
        };
        let style = ResolvedTextStyle {
            font_size: Points(18.0),
            color: nsh_core::Color(0x0000_00ff),
            decoration: nsh_core::TextDecoration {
                underline: true,
                line_through: false,
            },
            decoration_style: nsh_core::DecorationStyle::Dashed,
            decoration_color: Some(nsh_core::Color(0xff00_00ff)),
            decoration_thickness: Some(Points(2.0)),
            underline_offset: Some(Points(4.0)),
            ..ResolvedTextStyle::default()
        };
        // Two device pixels a point, as on a Retina display.
        let (scale, pad): (CGFloat, CGFloat) = (2.0, 4.0);
        for word in ["标普 500", "欧洲央行"] {
            let mut text = AttributedText::default();
            text.push(word, style);
            let engine = CoreTextEngine::default();
            let prepared = engine.prepare(&text);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let layout = layout
                .downcast::<super::CoreTextLayout>()
                .expect("CoreText");
            let (w, h) = (
                ((CGFloat::from(size.width.0) + 2.0 * pad) * scale).ceil() as usize,
                ((CGFloat::from(size.height.0) + 2.0 * pad) * scale).ceil() as usize,
            );
            // SAFETY: a constant of CoreGraphics; CoreGraphics allocates the
            // pixels (null data) and frees them with the context.
            let cx = unsafe {
                let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).expect("sRGB");
                CGBitmapContextCreate(
                    std::ptr::null_mut(),
                    w,
                    h,
                    8,
                    w * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }
            .expect("a bitmap context");
            // The bitmap is y up, as CoreText draws.
            CGContext::set_text_matrix(
                Some(&cx),
                CGAffineTransform {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: 1.0,
                    tx: 0.0,
                    ty: 0.0,
                },
            );
            CGContext::scale_ctm(Some(&cx), scale, scale);
            CGContext::translate_ctm(Some(&cx), pad, pad);
            let mut stretches = super::Stretches::new(&text);
            assert!(layout.strikethrough);
            for line in &layout.lines {
                super::draw_glyphs(&cx, line, &mut stretches);
                super::draw_decorations(&cx, line, &mut stretches);
            }
            let stride = CGBitmapContextGetBytesPerRow(Some(&cx));
            // SAFETY: the context's `stride * h` bytes, which it keeps.
            let pixels = unsafe {
                std::slice::from_raw_parts(
                    CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                    stride * h,
                )
            };
            // Runs of columns with red (premultiplied: red over green, an
            // alpha), as (start, length) in points from the text's left.
            let mut dashes: Vec<(CGFloat, CGFloat)> = Vec::new();
            let mut run: Option<(usize, CGFloat)> = None;
            for x in 0..=w {
                let red = (0..h)
                    .filter(|_| x < w)
                    .map(|y| {
                        let p = &pixels[y * stride + x * 4..][..2];
                        CGFloat::from(p[0].saturating_sub(p[1])) / 255.0
                    })
                    .fold(0.0, CGFloat::max);
                if red > 0.04 {
                    run = Some(run.map_or((x, red), |(start, sum)| (start, sum + red)));
                } else if let Some((start, sum)) = run.take() {
                    dashes.push((start as CGFloat / scale - pad, sum / scale));
                }
            }
            let gaps: Vec<CGFloat> = dashes
                .windows(2)
                .map(|d| d[1].0 - d[0].0 - d[0].1)
                .collect();
            let spread = gaps.iter().copied().fold(CGFloat::MIN, CGFloat::max)
                - gaps.iter().copied().fold(CGFloat::MAX, CGFloat::min);
            assert!(
                dashes.len() >= 2
                    && dashes.iter().all(|d| (d.1 - 6.0).abs() < 0.25)
                    && spread <= 1.0 / scale + 0.01,
                "{word}: dashes (start, length) {dashes:?}"
            );
            let last = dashes[dashes.len() - 1];
            assert!(
                dashes[0].0.abs() < 0.5
                    && (last.0 + last.1 - CGFloat::from(size.width.0)).abs() < 0.5,
                "{word}: {dashes:?} under {} points",
                size.width.0
            );
        }
    }

    /// Text in a leaning font draws leaning: each run draws in its own text
    /// matrix, which holds the font's shear.
    #[test]
    fn leaning_text_draws_leaning() {
        use objc2_core_foundation::{CGAffineTransform, CGFloat};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
            CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
        };
        // How far right of its bottom half the ink's top half lies, in
        // pixels, for "斜体中文" drawn in `style`.
        let lean = |style: ResolvedTextStyle| {
            let mut text = AttributedText::default();
            text.push("斜体中文", style);
            let engine = CoreTextEngine::default();
            let prepared = engine.prepare(&text);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let layout = layout
                .downcast::<super::CoreTextLayout>()
                .expect("CoreText");
            let (w, h) = (
                size.width.0.ceil() as usize + 20,
                size.height.0.ceil() as usize + 4,
            );
            // SAFETY: a constant of CoreGraphics; CoreGraphics allocates
            // the pixels (null data) and frees them with the context.
            let cx = unsafe {
                let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).expect("sRGB");
                CGBitmapContextCreate(
                    std::ptr::null_mut(),
                    w,
                    h,
                    8,
                    w * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }
            .expect("a bitmap context");
            // The bitmap is y up, as CoreText draws.
            CGContext::set_text_matrix(
                Some(&cx),
                CGAffineTransform {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: 1.0,
                    tx: 0.0,
                    ty: 0.0,
                },
            );
            CGContext::translate_ctm(Some(&cx), 10.0, 2.0 as CGFloat);
            let mut stretches = super::Stretches::new(&text);
            for line in &layout.lines {
                super::draw_glyphs(&cx, line, &mut stretches);
            }
            let stride = CGBitmapContextGetBytesPerRow(Some(&cx));
            // SAFETY: the context's `stride * h` bytes, which it keeps.
            let pixels = unsafe {
                std::slice::from_raw_parts(
                    CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                    stride * h,
                )
            };
            let ink: Vec<(usize, usize)> = (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|&(x, y)| pixels[y * stride + x * 4 + 3] > 128)
                .collect();
            let top = ink.iter().map(|p| p.1).min().unwrap_or(0);
            let bottom = ink.iter().map(|p| p.1).max().unwrap_or(0);
            let middle = (top + bottom) / 2;
            let mean = |half: &dyn Fn(usize) -> bool| {
                let xs: Vec<f64> = ink
                    .iter()
                    .filter(|p| half(p.1))
                    .map(|p| p.0 as f64)
                    .collect();
                xs.iter().sum::<f64>() / xs.len().max(1) as f64
            };
            // Row 0 is the bitmap's top.
            mean(&|y| y < middle) - mean(&|y| y > middle)
        };
        let style = |italic: bool| ResolvedTextStyle {
            font_size: Points(32.0),
            italic,
            ..ResolvedTextStyle::default()
        };
        let (upright, italic) = (lean(style(false)), lean(style(true)));
        assert!(
            italic - upright > 2.0,
            "upright {upright:.2}, italic {italic:.2}"
        );
    }

    /// `backgroundClip: "text"` paints where the glyphs draw and nowhere
    /// else: leaning glyphs lean once, and a hidden run shows nothing.
    #[test]
    fn a_clipped_background_stays_inside_the_glyphs() {
        use objc2_core_foundation::{CGFloat, CGSize};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
            CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
        };
        const RED: nsh_core::Color = nsh_core::Color(0xff0000ff);
        let style = |italic: bool, hidden: bool| ResolvedTextStyle {
            font_size: Points(32.0),
            color: RED,
            italic,
            hidden,
            ..ResolvedTextStyle::default()
        };
        let mut text = AttributedText::default();
        text.push("Fjord 斜体 ", style(true, false));
        text.push("HIDDEN", style(false, true));
        text.push(" end", style(false, false));
        let engine = CoreTextEngine::default();
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let layout = layout
            .downcast::<super::CoreTextLayout>()
            .expect("CoreText");
        let content =
            nsh_core::Bounds::new(nsh_core::geometry::point(Points(10.0), Points(4.0)), size);
        let (w, h) = (
            size.width.0.ceil() as usize + 20,
            size.height.0.ceil() as usize + 8,
        );
        // Each pixel's alpha in what `draw` draws, in a y-down context.
        let alpha = |draw: &dyn Fn(&CGContext)| -> Vec<u8> {
            // SAFETY: a constant of CoreGraphics; CoreGraphics allocates
            // the pixels (null data) and frees them with the context.
            let cx = unsafe {
                let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).expect("sRGB");
                CGBitmapContextCreate(
                    std::ptr::null_mut(),
                    w,
                    h,
                    8,
                    w * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }
            .expect("a bitmap context");
            CGContext::translate_ctm(Some(&cx), 0.0, h as CGFloat);
            CGContext::scale_ctm(Some(&cx), 1.0, -1.0);
            draw(&cx);
            let stride = CGBitmapContextGetBytesPerRow(Some(&cx));
            // SAFETY: the context's `stride * h` bytes, which it keeps.
            let pixels = unsafe {
                std::slice::from_raw_parts(
                    CGBitmapContextGetData(Some(&cx)).cast::<u8>(),
                    stride * h,
                )
            };
            (0..h)
                .flat_map(|y| (0..w).map(move |x| pixels[y * stride + x * 4 + 3]))
                .collect()
        };
        let glyphs = alpha(&|cx| super::paint(cx, &text, layout, content, None, None));
        let clipped = alpha(&|cx| {
            let size = CGSize::new(w as CGFloat, h as CGFloat);
            super::paint_clipped_background(cx, &text, layout, content, RED, &[], size);
        });
        // Antialiasing and font smoothing differ by a pixel at the edges.
        let near = |x: usize, y: usize| {
            (y.saturating_sub(1)..(y + 2).min(h))
                .any(|y| (x.saturating_sub(1)..(x + 2).min(w)).any(|x| glyphs[y * w + x] > 0))
        };
        let outside: Vec<(usize, usize)> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| clipped[y * w + x] > 64 && !near(x, y))
            .collect();
        assert!(
            outside.is_empty(),
            "{} pixels outside the glyphs, the first at {:?}",
            outside.len(),
            outside[0]
        );
        let solid = |alpha: &[u8]| alpha.iter().filter(|&&a| a > 200).count();
        assert!(
            solid(&clipped) * 2 > solid(&glyphs) && solid(&clipped) > 0,
            "{} of {} pixels filled",
            solid(&clipped),
            solid(&glyphs)
        );
    }

    /// The baseline of the first line, the attachment's top and the line's
    /// extent above and below the baseline.
    fn place(align: VerticalAlign) -> (f32, f32, f32, f32) {
        place_by(align, None)
    }

    /// [`place`], the attachment with a baseline of its own `baseline`
    /// below its top (the first baseline of the text in it).
    fn place_by(align: VerticalAlign, baseline: Option<f32>) -> (f32, f32, f32, f32) {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            ..ResolvedTextStyle::default()
        };
        let mut t = AttributedText::default();
        t.push("Ax", style);
        let mut alignments = nsh_core::AttachmentAlignments::default();
        alignments.set_baseline(t.len_utf16(), baseline.map(Points));
        alignments.push(&mut t, Size::new(Points(10.0), Points(30.0)), align, style);
        let prepared = engine.prepare_aligned(&t, &alignments);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let line = engine.lines(&layout).remove(0);
        let top = engine.attachments(&layout)[0].expect("shown").y.0;
        let baseline = line.y.0 + line.ascender.0;
        (baseline, top, line.ascender.0, line.descender.0)
    }

    /// An attachment with a baseline of its own (the first baseline of
    /// the text in it: a chip's label) stands on the line's by it, as an
    /// `inline-flex` box in CSS: what is under it goes into the line's descent. The other
    /// alignments place its box.
    #[test]
    fn an_attachment_stands_on_the_line_by_its_own_baseline() {
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let (baseline, top, up, down) = place_by(VerticalAlign::Baseline, Some(22.0));
        assert!(near(top, baseline - 22.0), "{top} {baseline}");
        assert!(near(up, 22.0) && near(down, 8.0), "{up} {down}");
        let boxed = place(VerticalAlign::TextTop);
        assert_eq!(place_by(VerticalAlign::TextTop, Some(22.0)), boxed);
    }

    #[test]
    fn attachments_sit_by_vertical_align() {
        let font = CoreTextEngine::default().fonts.get(&ResolvedTextStyle {
            font_size: Points(14.0),
            ..ResolvedTextStyle::default()
        });
        // SAFETY: a valid font.
        let (ascent, descent, x) = unsafe { (font.ascent(), font.descent(), font.x_height()) };
        let (ascent, descent, x) = (ascent as f32, descent as f32, x as f32);
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;

        let (baseline, top, up, down) = place(VerticalAlign::Baseline);
        assert!(near(top, baseline - 30.0), "{top} {baseline}");
        assert!(near(up, 30.0) && near(down, descent), "{up} {down}");

        // Its top at the font's: the line grows below the baseline.
        let (baseline, top, up, down) = place(VerticalAlign::TextTop);
        assert!(near(top, baseline - ascent), "{top} {baseline}");
        assert!(near(up, ascent) && near(down, 30.0 - ascent), "{up} {down}");

        // Its bottom at the font's (Android's `ImageSpan` default).
        let (baseline, top, up, down) = place(VerticalAlign::TextBottom);
        assert!(near(top + 30.0, baseline + descent), "{top} {baseline}");
        assert!(
            near(up, 30.0 - descent) && near(down, descent),
            "{up} {down}"
        );

        let (baseline, top, _, _) = place(VerticalAlign::Middle);
        assert!(near(top + 15.0, baseline - x / 2.0), "{top} {baseline}");
    }

    /// A chip taller than a fixed `lineHeight` grows its own line rather
    /// than painting over the line above; lines without one keep the height.
    #[test]
    fn attachments_taller_than_the_line_height_grow_their_line() {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            line_height: Points(20.0),
            ..ResolvedTextStyle::default()
        };
        let mut t = AttributedText::default();
        t.push("Ax\nAx", style);
        let mut alignments = nsh_core::AttachmentAlignments::default();
        alignments.push(
            &mut t,
            Size::new(Points(40.0), Points(28.0)),
            VerticalAlign::Middle,
            style,
        );
        t.push(" x\nAx", style);
        let prepared = engine.prepare_aligned(&t, &alignments);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 3);
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        assert!(near(lines[0].height.0, 20.0), "{:?}", lines[0].height);
        assert!(near(lines[2].height.0, 20.0), "{:?}", lines[2].height);
        assert!(lines[1].height.0 >= 28.0, "{:?}", lines[1].height);
        let top = engine.attachments(&layout)[0].expect("shown").y.0;
        let first_bottom = lines[0].y.0 + lines[0].height.0;
        assert!(top >= first_bottom - 0.5, "{top} {first_bottom}");
        assert!(top + 28.0 <= lines[2].y.0 + 0.5, "{top} {:?}", lines[2].y);
        assert!(near(size.height.0, 40.0 + lines[1].height.0), "{size:?}");
    }

    /// A `verticalAlign: "middle"` chip in text with a fixed `lineHeight`
    /// (a mention in a chat message): its middle at the text's (half the x
    /// height above the baseline), its line as tall as the others with its
    /// baseline where theirs is; a chip taller than the line grows its
    /// line by the same amount above and below.
    #[test]
    fn middle_attachments_center_on_the_text_and_keep_the_line_pitch() {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(17.0),
            line_height: Points(26.0),
            ..ResolvedTextStyle::default()
        };
        // SAFETY: a valid font.
        let x = unsafe { engine.fonts.get(&style).x_height() } as f32;
        for chip in [20.0, 18.0, 34.0] {
            let mut t = AttributedText::default();
            t.push("Ax\nAx ", style);
            let mut alignments = nsh_core::AttachmentAlignments::default();
            alignments.push(
                &mut t,
                Size::new(Points(40.0), Points(chip)),
                VerticalAlign::Middle,
                style,
            );
            t.push(" x\nAx\nAx", style);
            let prepared = engine.prepare_aligned(&t, &alignments);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let lines = engine.lines(&layout);
            assert_eq!(lines.len(), 4);
            let baselines: Vec<f32> = lines.iter().map(|l| l.y.0 + l.ascender.0).collect();
            let top = engine.attachments(&layout)[0].expect("shown").y.0;
            // The chip's middle on the text's, to under a point.
            let middle = baselines[1] - x / 2.0;
            assert!(
                (top + chip / 2.0 - middle).abs() < 1.0,
                "{chip}: chip middle {} text middle {middle}",
                top + chip / 2.0
            );
            let pitch: Vec<f32> = baselines.windows(2).map(|w| w[1] - w[0]).collect();
            // Lines without the chip: exactly the line height apart.
            assert!((pitch[2] - 26.0).abs() < 1.0, "{chip}: {pitch:?}");
            // The chip's line: grown as much above as below (none when the
            // chip fits).
            assert!((pitch[0] - pitch[1]).abs() < 1.0, "{chip}: {pitch:?}");
            let grown = lines[1].height.0 - 26.0;
            assert!(
                (pitch[0] - 26.0 - grown / 2.0).abs() < 1.0,
                "{chip}: {pitch:?}"
            );
            if chip <= 20.0 {
                assert!(grown.abs() < 0.5, "{chip}: {:?}", lines[1].height);
            } else {
                assert!(lines[1].height.0 >= chip, "{chip}: {:?}", lines[1].height);
            }
            assert!(top >= lines[0].y.0 + lines[0].height.0 - 0.5, "{chip}");
            assert!(top + chip <= lines[2].y.0 + 0.5, "{chip}");
        }
    }
    /// An attachment that fits a fixed `lineHeight` keeps its line that
    /// tall. CoreText puts the line's baseline at the strut rounded to a
    /// whole point but reports a run delegate's descent as given, so an
    /// unrounded strut measured the line a point taller than its text.
    #[test]
    fn an_attachment_that_fits_keeps_a_fixed_line_height() {
        let engine = CoreTextEngine::default();
        for (font_size, line_height) in [(15.0, 24.0), (13.0, 18.0), (14.0, 20.0), (17.0, 26.0)] {
            let style = ResolvedTextStyle {
                font_size: Points(font_size),
                line_height: Points(line_height),
                ..ResolvedTextStyle::default()
            };
            let measure = |chip: Option<(f32, Option<f32>)>| {
                let mut t = AttributedText::default();
                t.push("Ask ", style);
                let mut alignments = nsh_core::AttachmentAlignments::default();
                if let Some((height, baseline)) = chip {
                    alignments.set_baseline(t.len_utf16(), baseline.map(Points));
                    alignments.push(
                        &mut t,
                        Size::new(Points(40.0), Points(height)),
                        VerticalAlign::Baseline,
                        style,
                    );
                }
                t.push(" more", style);
                let prepared = engine.prepare_aligned(&t, &alignments);
                engine.measure(&prepared, None).height.0
            };
            assert_eq!(measure(None), line_height);
            for chip in [(10.0, None), (14.0, Some(11.0))] {
                assert_eq!(
                    measure(Some(chip)),
                    line_height,
                    "{font_size}/{line_height}: {chip:?}"
                );
            }
        }
    }

    /// Non-`middle` attachments taller than a fixed `lineHeight` grow only
    /// the side of the baseline they reach past, mixed attachments or larger
    /// spans on the same line keep room for both, and fitting attachments do
    /// not relax `MaximumLineHeight` on wrapped text lines.
    #[test]
    fn non_middle_attachments_grow_only_the_side_they_reach_past() {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(15.0),
            line_height: Points(26.0),
            ..ResolvedTextStyle::default()
        };
        let f = engine.fonts.get(&style);
        // SAFETY: a valid font.
        let (ascent, descent, leading) = unsafe { (f.ascent(), f.descent(), f.leading()) };
        let strut_down = (descent + (26.0 - (ascent + descent + leading)) / 2.0) as f32;

        let mut block = AttributedText::default();
        let mut block_align = nsh_core::AttachmentAlignments::default();
        block_align.push(
            &mut block,
            Size::new(Points(320.0), Points(450.0)),
            VerticalAlign::Baseline,
            style,
        );
        let prep = engine.prepare_aligned(&block, &block_align);
        let sz = engine.measure(&prep, Some(Points(320.0)));
        let lay = engine.layout(&prep, sz);
        let top = engine.attachments(&lay)[0].expect("shown").y.0;
        assert!(top.abs() < 1.0 && (sz.height.0 - (450.0 + strut_down)).abs() < 1.0);

        let three_lines = |align| {
            let mut t = AttributedText::default();
            t.push("Ax\nAx ", style);
            let mut a = nsh_core::AttachmentAlignments::default();
            a.push(&mut t, Size::new(Points(40.0), Points(80.0)), align, style);
            t.push(" x\nAx", style);
            let prep = engine.prepare_aligned(&t, &a);
            let lay = engine.layout(&prep, engine.measure(&prep, None));
            let lines = engine.lines(&lay);
            let top = engine.attachments(&lay)[0].expect("shown").y.0;
            assert!(
                top >= lines[0].y.0 + lines[0].height.0 - 0.5 && top + 80.0 <= lines[2].y.0 + 0.5
            );
            lines
                .iter()
                .map(|l| l.y.0 + l.ascender.0)
                .collect::<Vec<_>>()
        };
        assert!(
            (three_lines(VerticalAlign::TextTop)[1]
                - three_lines(VerticalAlign::TextTop)[0]
                - 26.0)
                .abs()
                < 1.5
        );
        let bot = three_lines(VerticalAlign::TextBottom);
        assert!((bot[2] - bot[1] - 26.0).abs() < 1.5);

        for (lh, img_h) in [(26.0, 100.0), (58.0, 35.0)] {
            let row = ResolvedTextStyle {
                line_height: Points(lh),
                ..style
            };
            let mut mixed = AttributedText::default();
            mixed.push("Ax\n", row);
            let mut mixed_align = nsh_core::AttachmentAlignments::default();
            mixed_align.push(
                &mut mixed,
                Size::new(Points(40.0), Points(img_h)),
                VerticalAlign::Baseline,
                row,
            );
            mixed.push(" ", row);
            mixed_align.push(
                &mut mixed,
                Size::new(Points(40.0), Points(img_h)),
                VerticalAlign::TextTop,
                row,
            );
            mixed.push(
                " Big",
                ResolvedTextStyle {
                    font_size: Points(48.0),
                    ..row
                },
            );
            mixed.push("\nHx", row);
            let prep = engine.prepare_aligned(&mixed, &mixed_align);
            let lay = engine.layout(&prep, engine.measure(&prep, None));
            let lines = engine.lines(&lay);
            let pts = engine.attachments(&lay);
            assert!(pts[0].expect("a0").y.0 >= lines[0].y.0 + lines[0].height.0 - 1.0);
            assert!(pts[1].expect("a1").y.0 + img_h <= lines[2].y.0 + 1.0);
        }

        let wrapped_h = |with_fitting: bool| {
            let mut t = AttributedText::default();
            t.push("Ax ", style);
            let mut a = nsh_core::AttachmentAlignments::default();
            if with_fitting {
                a.push(
                    &mut t,
                    Size::new(Points(12.0), Points(12.0)),
                    VerticalAlign::Baseline,
                    style,
                );
            }
            t.push(
                " Big words wrap onto pure text lines",
                ResolvedTextStyle {
                    font_size: Points(36.0),
                    ..style
                },
            );
            let prep = engine.prepare_aligned(&t, &a);
            engine.measure(&prep, Some(Points(100.0))).height.0
        };
        assert!((wrapped_h(true) - wrapped_h(false)).abs() < 0.5);
    }

    /// A text drawn while its content layer is still at an earlier, smaller
    /// frame (such as at the start of a `LayoutAnimation` that grows its
    /// height) records `cut`, and clears it once drawn in a layer that
    /// covers its whole content box.
    #[test]
    fn drawing_in_a_shorter_or_narrower_layer_marks_the_text_cut() {
        use std::cell::Cell;

        use nsh_core::{Bounds, Point, ViewKind};
        use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
        use objc2_core_graphics::{
            CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
            kCGColorSpaceSRGB,
        };

        let engine = CoreTextEngine::default();
        let mut text = AttributedText::default();
        text.push(
            "Line one\nLine two\nLine three\nLine four",
            ResolvedTextStyle {
                font_size: Points(16.0),
                line_height: Points(22.0),
                ..ResolvedTextStyle::default()
            },
        );
        let text = std::sync::Arc::new(text);
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, Some(Points(200.0)));
        let layout = engine.layout(&prepared, size);
        let mut state = crate::view::ViewState::new(1, ViewKind::Text);
        state.text = Some(Box::new(super::DrawnText {
            text,
            layout,
            content: Bounds::new(Point::default(), size),
            cut: Cell::new(false),
            selection: None,
            area_range: Cell::new(None),
            raster: Cell::new(None),
            selection_layer: std::cell::RefCell::new(None),
        }));

        // Draws in a layer of `w` by `h`; `dirty` is the height a partial
        // redraw (`setNeedsDisplayInRect`) clips to.
        let draw_at = |w: usize, h: usize, dirty: Option<CGFloat>| {
            // SAFETY: CoreGraphics allocates and owns the backing buffer.
            let cx = unsafe {
                let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).expect("sRGB");
                CGBitmapContextCreate(
                    std::ptr::null_mut(),
                    w,
                    h,
                    8,
                    w * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }
            .expect("a bitmap context");
            CGContext::translate_ctm(Some(&cx), 0.0, h as CGFloat);
            CGContext::scale_ctm(Some(&cx), 1.0, -1.0);
            if let Some(dirty) = dirty {
                let part = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as CGFloat, dirty));
                CGContext::clip_to_rect(Some(&cx), part);
            }
            super::draw(&cx, &state, CGSize::new(w as CGFloat, h as CGFloat));
            state.text.as_ref().unwrap().cut.get()
        };

        let full_w = size.width.0.ceil() as usize;
        let full_h = size.height.0.ceil() as usize;
        assert!(
            draw_at(full_w, full_h / 2, None),
            "shorter layer cuts the text"
        );
        assert!(
            draw_at(full_w / 2, full_h, None),
            "narrower layer cuts the text"
        );
        assert!(
            !draw_at(full_w, full_h, None),
            "full layer clears the cut mark"
        );
        // One recolored line drawn again in a layer that holds all of the
        // text: the picture still covers it (`damage` stays partial).
        assert!(
            !draw_at(full_w, full_h, Some(22.0)),
            "a partial redraw of a whole picture cuts nothing"
        );
    }
}

#[cfg(test)]
mod selection_menu {
    use super::{appkit_title, look_up_title};

    /// The selection menu's keys are AppKit's: each one is in its
    /// `MenuCommands` strings (a missing key would answer the fallback),
    /// here in English, the test binary's only localization.
    #[test]
    fn the_selection_menu_titles_are_appkits_own() {
        for (key, english) in [
            ("Copy", "Copy"),
            ("Select All", "Select All"),
            ("Look Up \\U201C%@\\U201D", "Look Up \u{201c}%@\u{201d}"),
            (
                "Look Up \\U201C%@\\U2026\\U201D",
                "Look Up \u{201c}%@\u{2026}\u{201d}",
            ),
        ] {
            assert_eq!(appkit_title(key, "<none>"), english, "{key}");
        }
        assert_eq!(appkit_title("No Such Menu Command", "Fallback"), "Fallback");
        assert_eq!(
            look_up_title("  hello  ", appkit_title),
            "Look Up \u{201c}hello\u{201d}"
        );
    }

    /// Look Up quotes the first 30 characters, then an ellipsis, in the
    /// order the language's template puts the quote.
    #[test]
    fn look_up_quotes_the_start_of_the_selection_where_the_language_puts_it() {
        let japanese = |key: &str, _: &str| {
            if key.contains("U2026") {
                "\u{201c}%@\u{2026}\u{201d}を調べる".to_owned()
            } else {
                "\u{201c}%@\u{201d}を調べる".to_owned()
            }
        };
        assert_eq!(
            look_up_title("辞書", japanese),
            "\u{201c}辞書\u{201d}を調べる"
        );
        let long = "abcdefghijklmnopqrstuvwxyz0123456789";
        assert_eq!(
            look_up_title(long, japanese),
            "\u{201c}abcdefghijklmnopqrstuvwxyz0123\u{2026}\u{201d}を調べる"
        );
        let english = |_: &str, english: &str| english.to_owned();
        assert_eq!(
            look_up_title(&"x".repeat(30), english),
            format!("Look Up \u{201c}{}\u{201d}", "x".repeat(30))
        );
        // A template without its placeholder keeps the English one.
        assert_eq!(
            look_up_title("word", |_: &str, _: &str| "Look Up".to_owned()),
            "Look Up \u{201c}word\u{201d}"
        );
    }
}

#[cfg(test)]
mod hit_regressions {
    use super::*;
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
    fn a_blank_line_hits_before_its_hard_break() {
        for separator in [
            "\n", "\r", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let (engine, layout) = layout(&format!("xy{separator}{separator}b"), None);
            let start = TextPosition::new(
                2 + separator.encode_utf16().count() as u32,
                Affinity::Downstream,
            );
            let caret = engine.caret_rect(&layout, start).unwrap();
            assert_eq!(
                engine.hit_test(&layout, caret.center()),
                start,
                "{separator:?}"
            );
        }
    }

    #[test]
    fn short_box_keeps_first_line_at_its_normal_position() {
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
    fn box_slightly_shorter_than_measured_keeps_its_line() {
        // A box rounded down by half a point (a parent shrinking it to
        // device pixels) is still a box for one line.
        let engine = CoreTextEngine::default();
        for s in ["What can I help with?", "有什么我可以帮你的？"] {
            let mut text = AttributedText {
                align: TextAlign::Center,
                ..Default::default()
            };
            text.push(
                s,
                ResolvedTextStyle {
                    font_size: Points(27.0),
                    ..Default::default()
                },
            );
            let prepared = engine.prepare(&text);
            let measured = engine.measure(&prepared, None);
            let natural = engine.layout(&prepared, measured);
            let short = engine.layout(
                &prepared,
                Size::new(measured.width, Points(measured.height.0 - 0.5)),
            );
            let expected = engine.lines(&natural);
            let actual = engine.lines(&short);
            assert_eq!(expected.len(), 1, "{s}");
            assert_eq!(actual.len(), 1, "{s}");
            assert_eq!(actual[0].end, expected[0].end, "{s}");
            assert!((actual[0].y.0 - expected[0].y.0).abs() < 0.01, "{s}");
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
            let line = &layout.lines[0];
            assert!(
                line.range.location + line.range.length < prepared.length,
                "{mode:?}"
            );
            assert_eq!(line.hit_end, prepared.length, "{mode:?}: ellipsized");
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
    /// A selection over lines set further apart than their glyphs (a line
    /// height) is one band, not stripes with the line spacing between.
    #[test]
    fn selected_lines_touch_across_the_line_height() {
        let engine = CoreTextEngine::default();
        let mut text = AttributedText::default();
        let text_style = ResolvedTextStyle {
            font_size: Points(16.0),
            line_height: Points(32.0),
            ..Default::default()
        };
        text.push(
            "one two three four five six seven eight nine ten",
            text_style,
        );
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, Some(Points(80.0)));
        let layout = engine.layout(&prepared, size);
        assert!(engine.lines(&layout).len() >= 3);
        let mut rects = Vec::new();
        engine.range_rects(&layout, 0..48, &mut rects);
        assert!(rects.len() >= 3, "{rects:?}");
        for pair in rects.windows(2) {
            let bottom = pair[0].origin.y + pair[0].size.height;
            assert!(
                (bottom.0 - pair[1].origin.y.0).abs() < 0.01,
                "a gap between lines: {pair:?}"
            );
        }
        assert!(rects[0].origin.y.0 <= 0.01, "{rects:?}");
        let last = rects.last().unwrap();
        assert!(
            (last.origin.y + last.size.height).0 >= size.height.0 - 0.01,
            "{rects:?} {size:?}"
        );
    }

    /// A range of left-to-right text on one line is one rectangle, even
    /// where runs of other fonts leave room between them (Chinese next to
    /// Latin punctuation).
    #[test]
    fn a_left_to_right_range_is_one_rectangle_per_line() {
        let engine = CoreTextEngine::default();
        let mut text = AttributedText::default();
        let style = ResolvedTextStyle {
            font_size: Points(17.0),
            font_family: Some(nsh_core::FontFamily::new("Seravek")),
            line_height: Points(17.0 * 1.7),
            ..Default::default()
        };
        text.push(
            "\u{8bbe}\u{8ba1}\u{ff09}\u{ff0c}\u{6539}\u{540d}/\u{88c1}\u{526a}\u{5fc5}\u{987b}",
            style,
        );
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let mut rects = Vec::new();
        engine.range_rects(&layout, 0..11, &mut rects);
        assert_eq!(rects.len(), 1, "{rects:?}");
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

    #[test]
    fn truncated_rtl_last_line_stays_right_aligned() {
        let engine = CoreTextEngine::default();
        let arabic = "مرحبا بالعالم هذا نص عربي طويل جدا للاختبار المتعدد الأسطر";
        let width = Points(140.0);
        let visual_edges = |layout: &TextLayout| {
            let laid = layout.downcast::<CoreTextLayout>().expect("CoreTextLayout");
            laid.lines
                .iter()
                .map(|l| {
                    // SAFETY: valid CTLine.
                    let w = unsafe {
                        l.line.typographic_bounds(
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        )
                    };
                    // SAFETY: valid CTLine.
                    let trailing = unsafe { l.line.trailing_whitespace_width() };
                    (l.origin.x, l.origin.x + w - trailing)
                })
                .collect::<Vec<_>>()
        };
        for (align, rtl, writing_direction) in [
            (TextAlign::Auto, false, None),
            (TextAlign::Auto, true, Some(false)),
            (TextAlign::Justify, false, None),
            (TextAlign::Left, true, Some(true)),
        ] {
            let mut text = AttributedText {
                align,
                rtl,
                writing_direction,
                max_lines: 2,
                ellipsize: EllipsizeMode::Tail,
                ..Default::default()
            };
            text.push(arabic, ResolvedTextStyle::default());
            let prepared = engine.prepare(&text);
            let measured = engine.measure(&prepared, Some(width));
            let layout = engine.layout(&prepared, Size::new(width, measured.height));
            let edges = visual_edges(&layout);
            assert_eq!(
                edges.len(),
                2,
                "{align:?} rtl={rtl} dir={writing_direction:?}"
            );
            match align {
                TextAlign::Left => {
                    assert!(
                        edges[0].0.abs() < 0.01 && edges[1].0.abs() < 0.01,
                        "explicit Left stays left-aligned: {edges:?}"
                    );
                }
                _ => {
                    assert!(
                        edges[1].0 > 0.1,
                        "truncated RTL last line must not snap to x = 0: {edges:?}"
                    );
                    assert!(
                        (edges[0].1 - width.0 as CGFloat).abs() < 0.01
                            && (edges[1].1 - width.0 as CGFloat).abs() < 0.01,
                        "RTL lines must flush to the right edge ({width:?}): {edges:?}"
                    );
                }
            }
        }

        // Clipped Arabic line wider than the box starts at the right edge and
        // overflows left instead of clamping to `x = 0`.
        let mut clipped = AttributedText {
            align: TextAlign::Auto,
            max_lines: 1,
            ellipsize: EllipsizeMode::Clip,
            ..Default::default()
        };
        clipped.push(arabic, ResolvedTextStyle::default());
        let prepared = engine.prepare(&clipped);
        let narrow = Points(60.0);
        let clip_layout = engine.layout(&prepared, Size::new(narrow, Points(30.0)));
        let clip_edges = visual_edges(&clip_layout);
        assert_eq!(clip_edges.len(), 1);
        assert!(clip_edges[0].0 < 0.0, "{clip_edges:?}");
        assert!(
            (clip_edges[0].1 - narrow.0 as CGFloat).abs() < 0.01,
            "{clip_edges:?}"
        );

        // Two paragraphs under `Auto`: LTR first paragraph left, truncated RTL second paragraph right.
        let mut mixed = AttributedText {
            align: TextAlign::Auto,
            max_lines: 2,
            ellipsize: EllipsizeMode::Tail,
            ..Default::default()
        };
        mixed.push(
            "Hi\nمرحبا بالعالم هذا نص عربي طويل",
            ResolvedTextStyle::default(),
        );
        let prepared = engine.prepare(&mixed);
        let box_w = Points(160.0);
        let layout = engine.layout(&prepared, Size::new(box_w, Points(120.0)));
        let edges = visual_edges(&layout);
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert!(
            edges[0].0.abs() < 0.01,
            "LTR paragraph stays left: {edges:?}"
        );
        assert!(
            edges[1].0 > 0.1 && (edges[1].1 - box_w.0 as CGFloat).abs() < 0.01,
            "truncated RTL second paragraph stays right: {edges:?}"
        );
    }
    /// The core shares measurements between the widths from a text's widest
    /// line to the one measured (`breaks_lines_greedily`): each of them
    /// must measure the same.
    #[test]
    fn widths_that_hold_the_widest_line_measure_the_same() {
        let engine = CoreTextEngine::default();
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

    /// The paragraph's fixed line height is the root strut's, not whatever
    /// inline span happens to start the text (a small inline-code span).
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
        let text = |first_small| {
            let mut text = AttributedText {
                paragraph_strut: Some(root),
                ..Default::default()
            };
            if first_small {
                text.push("`code`", small);
                text.push(" 中文正文", root);
            } else {
                text.push("中文正文 ", root);
                text.push("`code`", small);
            }
            text
        };
        let engine = CoreTextEngine::default();
        let measure = |first_small| {
            let prepared = engine.prepare(&text(first_small));
            let size = engine.measure(&prepared, Some(Points(300.0)));
            let baseline = engine
                .first_baseline(&prepared, Points(300.0))
                .expect("a first line");
            (size.height.0, baseline.0)
        };
        let small_first = measure(true);
        let plain_first = measure(false);
        assert!(
            (small_first.0 - plain_first.0).abs() < 0.01,
            "height: small first {small_first:?}, plain first {plain_first:?}"
        );
        assert!(
            (small_first.1 - plain_first.1).abs() < 0.01,
            "baseline: small first {small_first:?}, plain first {plain_first:?}"
        );
        assert!(
            (plain_first.0 - 22.75f32.ceil()).abs() < 0.01,
            "{plain_first:?}"
        );

        // Even when no root-sized glyph is present, the strut keeps the
        // smaller inline box from lowering the paragraph or moving its baseline.
        let only = |small_style| {
            let mut text = AttributedText {
                paragraph_strut: Some(root),
                ..Default::default()
            };
            text.push("`code`", if small_style { small } else { root });
            text
        };
        let measure_only = |small_style| {
            let prepared = engine.prepare(&only(small_style));
            let size = engine.measure(&prepared, Some(Points(300.0)));
            let baseline = engine
                .first_baseline(&prepared, Points(300.0))
                .expect("a first line");
            (size.height.0, baseline.0)
        };
        let small_only = measure_only(true);
        let root_only = measure_only(false);
        assert!(
            (small_only.0 - root_only.0).abs() < 0.01 && (small_only.1 - root_only.1).abs() < 0.01,
            "small only {small_only:?}, root only {root_only:?}"
        );
    }

    /// Pure CJK text whose fixed `lineHeight` equals CoreText's natural
    /// rounded height (such as `13pt / lineHeight 16` in captions) falls back
    /// to PingFang with a smaller typographic ascent and descent than the
    /// system UI font. CoreText skips expanding `CTLine` typographic bounds
    /// while still placing the baseline at the natural offset from the line
    /// top; the strut pass must not double-shift the baseline downward (which
    /// clipped bottom strokes at `y = 0`) and `measure` must keep the full
    /// fixed line height.
    #[test]
    fn cjk_at_natural_line_height_keeps_full_height_and_unclipped_descenders() {
        let engine = CoreTextEngine::default();
        let make = |content: &str, font_size: f32, line_height: f32| {
            let mut text = AttributedText::default();
            text.push(
                content,
                ResolvedTextStyle {
                    font_size: Points(font_size),
                    line_height: Points(line_height),
                    ..Default::default()
                },
            );
            text
        };
        let inspect = |text: &AttributedText, max_width: f32| {
            let prepared = engine.prepare(text);
            let measured = engine.measure(&prepared, Some(Points(max_width)));
            let layout = engine.layout(&prepared, measured);
            let core = layout.downcast::<CoreTextLayout>().expect("CoreTextLayout");
            let baselines: Vec<CGFloat> = core
                .lines
                .iter()
                .map(|line| core.height - line.origin.y)
                .collect();
            let ink_bottoms: Vec<CGFloat> = core
                .lines
                .iter()
                .map(|line| {
                    // SAFETY: `line.line` is a valid CTLine.
                    let glyph_bounds = unsafe {
                        line.line
                            .bounds_with_options(CTLineBoundsOptions::UseGlyphPathBounds)
                    };
                    line.origin.y + glyph_bounds.origin.y
                })
                .collect();
            let lines = engine.lines(&layout);
            (measured.height.0, baselines, ink_bottoms, lines)
        };

        // 13pt / lineHeight 16: pure CJK captions vs mixed ASCII+CJK vs ASCII.
        let (mix_h, mix_b, mix_ink, _) = inspect(&make("2 个模型", 13.0, 16.0), 300.0);
        let (asc_h, asc_b, asc_ink, _) = inspect(&make("Hello gjpqy", 13.0, 16.0), 300.0);
        assert!((mix_h - 16.0).abs() < 0.01, "mixed height {mix_h}");
        assert!((asc_h - 16.0).abs() < 0.01, "ascii height {asc_h}");
        assert!(mix_ink[0] > 0.0, "mixed ink bottom {:?}", mix_ink);
        assert!(asc_ink[0] > 0.0, "ascii ink bottom {:?}", asc_ink);

        for sample in ["用于新对话。", "暂时无法读取额度"] {
            let text = make(sample, 13.0, 16.0);
            let (h, b, ink, lines) = inspect(&text, 300.0);
            assert!(
                (h - 16.0).abs() < 0.01,
                "{sample}: expected height 16.0, got {h}"
            );
            assert!(
                (b[0] - mix_b[0]).abs() < 0.01 && (b[0] - asc_b[0]).abs() < 0.01,
                "{sample}: baseline {:?} should match mixed {:?} and ascii {:?}",
                b,
                mix_b,
                asc_b
            );
            assert!(
                ink[0] > 0.5,
                "{sample}: glyph ink bottom must stay safely above y = 0, got {:?}",
                ink
            );
            assert!(
                (lines[0].height.0 - 16.0).abs() < 0.01 && lines[0].y.0.abs() < 0.01,
                "{sample}: expected full 16pt line box at y=0, got {:?}",
                lines[0]
            );
            assert!(
                lines[0].descender.0 > 0.0,
                "{sample}: line descender should stay positive, got {:?}",
                lines[0].descender
            );
            let prepared = engine.prepare(&text);
            let layout = engine.layout(&prepared, engine.measure(&prepared, Some(Points(300.0))));
            let mut rects = Vec::new();
            engine.range_rects(&layout, 0..sample.encode_utf16().count() as u32, &mut rects);
            assert_eq!(rects.len(), 1, "{sample}: single selection rect");
            assert!(
                (rects[0].size.height.0 - 16.0).abs() < 0.01 && rects[0].origin.y.0.abs() < 0.01,
                "{sample}: selection rect should span full line height, got {:?}",
                rects[0]
            );
            let caret = engine
                .caret_rect(&layout, TextPosition::new(0, Affinity::Downstream))
                .expect("caret");
            assert!(
                (caret.size.height.0 - 16.0).abs() < 0.01 && caret.origin.y.0.abs() < 0.01,
                "{sample}: caret rect should span full line height, got {caret:?}"
            );
        }

        // Other font sizes where integer lineHeight matches CoreText's natural
        // rounded height (including 22/26 and 28/33 which undermeasure across
        // macOS versions).
        for (fs, lh) in [
            (10.0, 12.0),
            (11.0, 13.0),
            (12.0, 15.0),
            (14.0, 17.0),
            (15.0, 18.0),
            (22.0, 26.0),
            (28.0, 33.0),
        ] {
            let text = make("用于新对话。", fs, lh);
            let (h, b, ink, lines) = inspect(&text, 400.0);
            let (asc_h, asc_b, _, asc_lines) = inspect(&make("Hello gjpqy", fs, lh), 400.0);
            assert!(
                h >= lh - 0.01 && (h - asc_h).abs() < 0.01,
                "{fs}/{lh}: measured height {h} expected >= {lh} and matching ASCII {asc_h}"
            );
            assert!(
                (b[0] - asc_b[0]).abs() < 0.01,
                "{fs}/{lh}: CJK baseline {:?} vs ASCII {:?}",
                b,
                asc_b
            );
            assert!(
                ink[0] > 0.5,
                "{fs}/{lh}: CJK ink bottom {:?} must stay above y = 0",
                ink
            );
            assert!(
                (lines[0].height.0 - lh).abs() < 0.01 && lines[0].y.0.abs() < 0.01,
                "{fs}/{lh}: CJK line box expected height={lh}, y=0, got {:?}",
                lines[0]
            );
            assert!(
                (asc_lines[0].height.0 - lh).abs() < 0.01 && asc_lines[0].y.0.abs() < 0.01,
                "{fs}/{lh}: ASCII line box expected height={lh}, y=0, got {:?}",
                asc_lines[0]
            );
            let prepared = engine.prepare(&text);
            let layout = engine.layout(&prepared, engine.measure(&prepared, Some(Points(400.0))));
            let mut rects = Vec::new();
            engine.range_rects(&layout, 0..6, &mut rects);
            assert_eq!(rects.len(), 1);
            assert!(
                (rects[0].size.height.0 - lh).abs() < 0.01 && rects[0].origin.y.0.abs() < 0.01,
                "{fs}/{lh}: selection rect height expected {lh}, got {:?}",
                rects[0]
            );
        }

        // Multi-line wrapped pure CJK at 13 / 16: every line gets 16pt and
        // the last line is unclipped.
        let (wrap_h, wrap_b, wrap_ink, _) = inspect(
            &make(
                "用于新对话的默认模型设置说明文字内容非常长会自动换行显示多行",
                13.0,
                16.0,
            ),
            120.0,
        );
        assert!(
            wrap_b.len() >= 3,
            "expected >=3 wrapped lines, got {:?}",
            wrap_b
        );
        assert!(
            (wrap_h - wrap_b.len() as f32 * 16.0).abs() < 0.01,
            "wrapped height {wrap_h} vs {} * 16",
            wrap_b.len()
        );
        for pair in wrap_b.windows(2) {
            assert!(
                ((pair[1] - pair[0]) - 16.0).abs() < 0.01,
                "wrapped line step {:?} expected 16.0",
                wrap_b
            );
        }
        for (idx, &bot) in wrap_ink.iter().enumerate() {
            assert!(bot > 0.5, "wrapped line {idx} ink bottom {bot} clipped");
        }

        // Explicit newline from mixed line into pure CJK last line.
        let (nl_h, nl_b, nl_ink, _) = inspect(
            &make(
                "2 个模型
用于新对话。",
                13.0,
                16.0,
            ),
            300.0,
        );
        assert!((nl_h - 32.0).abs() < 0.01, "2-line height {nl_h}");
        assert!(
            ((nl_b[1] - nl_b[0]) - 16.0).abs() < 0.01,
            "2-line step {:?}",
            nl_b
        );
        assert!(nl_ink[1] > 0.5, "2-line last ink bottom {:?}", nl_ink);

        // No explicit lineHeight: pure CJK must still stay unclipped.
        let (_, _, no_lh_ink, _) = inspect(&make("用于新对话。", 13.0, 0.0), 300.0);
        assert!(
            no_lh_ink[0] > 0.0,
            "no lineHeight ink bottom {:?}",
            no_lh_ink
        );

        // Smaller CJK span inside a 13 / 16 root strut still aligns to the
        // root strut baseline without clipping.
        let root_13_16 = ResolvedTextStyle {
            font_size: Points(13.0),
            line_height: Points(16.0),
            ..Default::default()
        };
        let small_10 = ResolvedTextStyle {
            font_size: Points(10.0),
            line_height: Points(16.0),
            ..Default::default()
        };
        let mut small_text = AttributedText {
            paragraph_strut: Some(root_13_16),
            ..Default::default()
        };
        small_text.push("用于新对话。", small_10);
        let (small_h, small_b, small_ink, _) = inspect(&small_text, 300.0);
        assert!((small_h - 16.0).abs() < 0.01, "small span height {small_h}");
        assert!(
            (small_b[0] - mix_b[0]).abs() < 0.01,
            "small span baseline {:?} should align to root {:?}",
            small_b,
            mix_b
        );
        assert!(small_ink[0] > 0.5, "small span ink bottom {:?}", small_ink);

        // 13pt CJK span inside a 16pt / 16 root strut (span hits 13/16
        // natural height while root strut baseline is deeper): aligns to the
        // root strut and keeps positive ink bottom and descender.
        let root_16_16 = ResolvedTextStyle {
            font_size: Points(16.0),
            line_height: Points(16.0),
            ..Default::default()
        };
        let mut root_16_ref = AttributedText {
            paragraph_strut: Some(root_16_16),
            ..Default::default()
        };
        root_16_ref.push("Hello", root_16_16);
        let (_, root_16_b, _, _) = inspect(&root_16_ref, 300.0);
        let mut span_13_in_16 = AttributedText {
            paragraph_strut: Some(root_16_16),
            ..Default::default()
        };
        span_13_in_16.push("用于新对话。", root_13_16);
        let (h16, b16, ink16, lines16) = inspect(&span_13_in_16, 300.0);
        assert!((h16 - 16.0).abs() < 0.01, "13-in-16/16 height {h16}");
        assert!(
            (b16[0] - root_16_b[0]).abs() < 0.01,
            "13-in-16/16 baseline {:?} vs root {:?}",
            b16,
            root_16_b
        );
        assert!(ink16[0] > 0.0, "13-in-16/16 ink bottom {:?}", ink16);
        assert!(
            lines16[0].descender.0 > 0.0,
            "13-in-16/16 descender {:?}",
            lines16[0].descender
        );
        assert!(
            (lines16[0].height.0 - 16.0).abs() < 0.01,
            "13-in-16/16 line height {:?}",
            lines16[0].height
        );

        // Multi-line pure CJK at 22 / 26: selection range_rects cover every
        // line seamlessly (no inter-line gaps), caret matches line height, and
        // hit_test near the bottom edge of line 0 stays on line 0.
        let multi_cjk = make(
            "用于新对话的默认模型设置说明文字内容非常长会自动换行",
            22.0,
            26.0,
        );
        let multi_prep = engine.prepare(&multi_cjk);
        let multi_size = engine.measure(&multi_prep, Some(Points(160.0)));
        let multi_layout = engine.layout(&multi_prep, multi_size);
        let multi_lines = engine.lines(&multi_layout);
        assert!(multi_lines.len() >= 3, "expected >=3 lines at 22/26");
        assert!(
            (multi_size.height.0 - multi_lines.len() as f32 * 26.0).abs() < 0.01,
            "22/26 multi-line height {} vs {} * 26",
            multi_size.height.0,
            multi_lines.len()
        );
        let mut multi_rects = Vec::new();
        engine.range_rects(
            &multi_layout,
            0..multi_cjk.text.encode_utf16().count() as u32,
            &mut multi_rects,
        );
        assert_eq!(multi_rects.len(), multi_lines.len());
        for (idx, (line, rect)) in multi_lines.iter().zip(&multi_rects).enumerate() {
            let expected_y = idx as f32 * 26.0;
            assert!(
                (line.y.0 - expected_y).abs() < 0.01 && (line.height.0 - 26.0).abs() < 0.01,
                "22/26 line {idx} box mismatch: {line:?}"
            );
            assert!(
                (rect.origin.y.0 - expected_y).abs() < 0.01
                    && (rect.size.height.0 - 26.0).abs() < 0.01,
                "22/26 selection rect {idx} mismatch: {rect:?}"
            );
        }
        // Clicking near the bottom edge of line 0 (y = 25.5, past PingFang's
        // raw 22pt height) must stay on line 0 rather than jumping to line 1.
        let near_bottom = engine.hit_test(&multi_layout, Point::new(Points(10.0), Points(25.5)));
        assert!(
            near_bottom.offset < multi_lines[1].start,
            "hit_test at y=25.5 jumped past line 0 ({:?} vs line 1 start {})",
            near_bottom,
            multi_lines[1].start
        );
    }

    /// When a tall inline attachment raises `MaximumLineHeight` above a
    /// natural fixed `lineHeight`, CoreText steps the tall line by its
    /// quantized metrics rather than raw `ascent + descent + leading`.
    /// Neither `measure()` nor `lay_out()` may drift on subsequent lines.
    #[test]
    fn natural_line_height_with_tall_attachment_or_large_span_has_no_drift() {
        let engine = CoreTextEngine::default();

        // 13 / 16 with a 20.5pt inline attachment (ascent 16.4, descent 4.1,
        // maxLH = 20.5) on line 0 and plain ASCII "Hello" on line 1:
        // CoreText measures exact 36.0pt (20 + 16), no 0.5pt inflation.
        let style_13 = ResolvedTextStyle {
            font_size: Points(13.0),
            line_height: Points(16.0),
            ..Default::default()
        };
        let mut att_text = AttributedText::default();
        let mut att_align = nsh_core::AttachmentAlignments::default();
        att_align.push(
            &mut att_text,
            Size::new(Points(20.0), Points(20.5)),
            nsh_core::VerticalAlign::Baseline,
            style_13,
        );
        att_align.set_baseline(0, Some(Points(16.4)));
        att_text.push(" abc\nHello", style_13);
        let att_prep = engine.prepare_aligned(&att_text, &att_align);
        let att_size = engine.measure(&att_prep, Some(Points(300.0)));
        assert!(
            (att_size.height.0 - 36.0).abs() < 0.01,
            "20.5pt attachment + ASCII expected height 36.0, got {}",
            att_size.height.0
        );
        let att_layout = engine.layout(&att_prep, att_size);
        let att_lines = engine.lines(&att_layout);
        assert_eq!(att_lines.len(), 2);
        assert!(
            (att_lines[1].height.0 - 16.0).abs() < 0.01 && (att_lines[1].y.0 - 20.0).abs() < 0.01,
            "line 1 after 20.5pt attachment expected y=20, h=16, got {:?}",
            att_lines[1]
        );

        // 22 / 26 where a tall attachment raises MaximumLineHeight to hold a
        // 30pt span on line 0, followed by pure CJK on line 1:
        // measure() must recover the exact 1pt CJK shortfall (matching the
        // ASCII counterpart, not 1.33pt), lay_out() must not spuriously
        // strut-shift line 1, and line 1 keeps a full 26pt line/selection box.
        let style_22 = ResolvedTextStyle {
            font_size: Points(22.0),
            line_height: Points(26.0),
            ..Default::default()
        };
        let style_30 = ResolvedTextStyle {
            font_size: Points(30.0),
            line_height: Points(26.0),
            ..Default::default()
        };
        let build_mixed_30 = |line1: &str| {
            let mut text = AttributedText {
                paragraph_strut: Some(style_22),
                ..Default::default()
            };
            let mut align = nsh_core::AttachmentAlignments::default();
            // A 28pt attachment raises MaximumLineHeight past 26pt so
            // CoreText lets the 30pt span on line 0 take its full ~35pt step.
            align.push(
                &mut text,
                Size::new(Points(12.0), Points(28.0)),
                nsh_core::VerticalAlign::Baseline,
                style_22,
            );
            align.set_baseline(0, Some(Points(23.0)));
            text.push(" Big", style_30);
            text.push("\n", style_22);
            text.push(line1, style_22);
            (text, align)
        };
        let (cjk_t, cjk_a) = build_mixed_30("用于新对话。");
        let (asc_t, asc_a) = build_mixed_30("Hello");
        let cjk_prep = engine.prepare_aligned(&cjk_t, &cjk_a);
        let asc_prep = engine.prepare_aligned(&asc_t, &asc_a);
        let cjk_size = engine.measure(&cjk_prep, Some(Points(300.0)));
        let asc_size = engine.measure(&asc_prep, Some(Points(300.0)));
        assert!(
            (cjk_size.height.0 - asc_size.height.0).abs() < 0.01,
            "30pt + CJK height {} should match 30pt + ASCII height {}",
            cjk_size.height.0,
            asc_size.height.0
        );
        let cjk_layout = engine.layout(&cjk_prep, cjk_size);
        let asc_layout = engine.layout(&asc_prep, asc_size);
        let cjk_core = cjk_layout.downcast::<CoreTextLayout>().expect("layout");
        let asc_core = asc_layout.downcast::<CoreTextLayout>().expect("layout");
        assert_eq!(cjk_core.lines.len(), 2);
        assert_eq!(asc_core.lines.len(), 2);
        let cjk_b1 = cjk_core.height - cjk_core.lines[1].origin.y;
        let asc_b1 = asc_core.height - asc_core.lines[1].origin.y;
        assert!(
            (cjk_b1 - asc_b1).abs() < 0.01,
            "line 1 baseline drifted (spurious strut shift?): cjk={cjk_b1} vs asc={asc_b1}"
        );
        // SAFETY: valid CTLine.
        let glyph_bounds = unsafe {
            cjk_core.lines[1]
                .line
                .bounds_with_options(CTLineBoundsOptions::UseGlyphPathBounds)
        };
        let ink_bottom = cjk_core.lines[1].origin.y + glyph_bounds.origin.y;
        assert!(
            ink_bottom > 0.5,
            "30pt + CJK line 1 ink bottom clipped: {ink_bottom}"
        );
        let cjk_lines = engine.lines(&cjk_layout);
        assert!(
            (cjk_lines[1].height.0 - 26.0).abs() < 0.01,
            "30pt + CJK line 1 box height expected 26.0, got {:?}",
            cjk_lines[1]
        );
        let mut rects = Vec::new();
        engine.range_rects(
            &cjk_layout,
            cjk_lines[1].start..cjk_lines[1].end,
            &mut rects,
        );
        assert_eq!(rects.len(), 1);
        assert!(
            (rects[0].size.height.0 - 26.0).abs() < 0.01,
            "30pt + CJK line 1 selection height expected 26.0, got {:?}",
            rects[0]
        );
    }

    /// A truncated uniform-style pure-CJK text at a natural fixed `lineHeight`
    /// exercises both the CJK last-line height deficit recovery and
    /// `TruncationGrowthCache` reuse across repeated widths.
    #[test]
    fn truncated_cjk_natural_line_height_preserves_height_across_growth_cache_hits() {
        let engine = CoreTextEngine::default();
        let make_truncated = |content: &str, max_lines: u32| {
            let mut text = AttributedText::default();
            text.push(
                content,
                ResolvedTextStyle {
                    font_size: Points(13.0),
                    line_height: Points(16.0),
                    ..Default::default()
                },
            );
            text.max_lines = max_lines;
            text.ellipsize = nsh_core::EllipsizeMode::Tail;
            text
        };

        let mut baseline_text = AttributedText::default();
        baseline_text.push(
            "Hello gjpqy",
            ResolvedTextStyle {
                font_size: Points(13.0),
                line_height: Points(16.0),
                ..Default::default()
            },
        );
        let ref_prep = engine.prepare(&baseline_text);
        let ref_size = engine.measure(&ref_prep, Some(Points(300.0)));
        let ref_layout = engine.layout(&ref_prep, ref_size);
        let ref_core = ref_layout.downcast::<CoreTextLayout>().expect("layout");
        let ref_baseline = ref_core.height - ref_core.lines[0].origin.y;

        // Single-line truncated CJK: first width populates `TruncationGrowthCache`,
        // second width hits the cache for the same resolved font set.
        let one_line = make_truncated("用于新对话的较长中文截断标题文本", 1);
        let prep1 = engine.prepare(&one_line);
        for width in [72.0_f32, 96.0_f32] {
            let size = engine.measure(&prep1, Some(Points(width)));
            assert!(
                (size.height.0 - 16.0).abs() < 0.01,
                "1-line truncated CJK at width {width}: expected height 16.0, got {}",
                size.height.0
            );
            let layout = engine.layout(&prep1, size);
            let core = layout.downcast::<CoreTextLayout>().expect("layout");
            assert_eq!(core.lines.len(), 1);
            let baseline = core.height - core.lines[0].origin.y;
            assert!(
                (baseline - ref_baseline).abs() < 0.01,
                "1-line truncated CJK baseline {baseline} drifted from ref {ref_baseline}"
            );
            let lines = engine.lines(&layout);
            assert!(
                (lines[0].height.0 - 16.0).abs() < 0.01 && lines[0].y.0.abs() < 0.01,
                "1-line truncated CJK line box expected y=0, h=16, got {:?}",
                lines[0]
            );
        }

        // Two-line truncated CJK: last line still recovers the full 16pt height.
        let two_lines = make_truncated(
            "用于新对话的较长中文截断正文内容，确保第二行仍然以纯中文结尾并触发省略号截断",
            2,
        );
        let prep2 = engine.prepare(&two_lines);
        for width in [96.0_f32, 120.0_f32] {
            let size = engine.measure(&prep2, Some(Points(width)));
            assert!(
                (size.height.0 - 32.0).abs() < 0.01,
                "2-line truncated CJK at width {width}: expected height 32.0, got {}",
                size.height.0
            );
            let layout = engine.layout(&prep2, size);
            let lines = engine.lines(&layout);
            assert_eq!(lines.len(), 2);
            assert!(
                (lines[1].height.0 - 16.0).abs() < 0.01 && (lines[1].y.0 - 16.0).abs() < 0.01,
                "2-line truncated CJK last line expected y=16, h=16, got {:?}",
                lines[1]
            );
        }
    }
}

#[cfg(test)]
mod cut_lines {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn paragraph_of(text: &str, at: CFIndex) -> Range<CFIndex> {
        let units = units(text);
        paragraph_around(|i| units[i as usize], units.len() as CFIndex, at)
    }

    #[test]
    fn a_paragraph_runs_as_its_first_strong_character() {
        let cases = [
            ("Programme of the evening", false),
            ("برنامج المساء", true),
            ("תוכנית בדיקה", true),
            // Digits and punctuation are not strong: the letters after
            // them decide.
            ("5 برنامج المساء", true),
            ("(4) תוכנית", true),
            ("12 Programme", false),
            // Nothing strong: left to right (UAX #9 P3).
            ("123 456", false),
            ("", false),
            // An isolate's content does not count (P2).
            ("\u{2067}אבג\u{2069} abc", false),
            ("\u{2066}abc\u{2069} אבג", true),
            // Only its own paragraph counts.
            ("123\nאבג", false),
        ];
        for (text, rtl) in cases {
            assert_eq!(natural_rtl(units(text)), rtl, "{text:?}");
        }
        // An unpaired surrogate is skipped.
        assert!(natural_rtl([0xd800, 0x05d0]));
    }

    #[test]
    fn a_paragraph_reaches_from_separator_to_separator() {
        let cases = [
            ("abc\nאבג", 0, 0..3),
            ("abc\nאבג", 2, 0..3),
            ("abc\nאבג", 4, 4..7),
            ("אבג\r\nabc", 5, 5..8),
            ("abc\u{2029}אבג", 4, 4..7),
            // Offsets are UTF-16: an emoji takes two units.
            ("😀\nאבג", 3, 3..6),
            // A line in the middle of a paragraph.
            ("abc אבג", 4, 0..7),
            // An empty paragraph between two breaks.
            ("abc\n\nאבג", 4, 4..4),
            ("", 0, 0..0),
            ("abc", 9, 0..3),
        ];
        for (text, at, paragraph) in cases {
            assert_eq!(paragraph_of(text, at), paragraph, "{text:?} at {at}");
        }
        // The direction of the paragraph holding a line's start.
        for (text, at, rtl) in [
            ("abc\nאבג", 0, false),
            ("abc\nאבג", 4, true),
            ("אבג\r\nabc", 5, false),
            ("abc אבג", 4, false),
        ] {
            let units = units(text);
            let paragraph = paragraph_of(text, at);
            let units = units[paragraph.start as usize..paragraph.end as usize].iter();
            assert_eq!(natural_rtl(units.copied()), rtl, "{text:?} at {at}");
        }
    }

    #[test]
    fn a_line_that_fits_goes_where_the_paragraph_aligns_its_lines() {
        use TextAlign::*;
        // (align, layout right to left, paragraph right to left, factor)
        let cases = [
            (Left, false, false, 0.0),
            (Left, true, true, 0.0),
            (Right, false, false, 1.0),
            (Right, true, true, 1.0),
            (Center, false, false, 0.5),
            (Center, true, true, 0.5),
            // Natural alignment: the paragraph's start side.
            (Auto, false, false, 0.0),
            (Auto, false, true, 1.0),
            // `auto` in a right-to-left block: the right, whatever the
            // content (`paragraph_key`).
            (Auto, true, false, 1.0),
            (Auto, true, true, 1.0),
            // A justified paragraph's last line: natural.
            (Justify, false, false, 0.0),
            (Justify, true, false, 0.0),
            (Justify, false, true, 1.0),
        ];
        for (align, layout_rtl, paragraph_rtl, factor) in cases {
            assert_eq!(
                flush_factor(align, layout_rtl, paragraph_rtl),
                factor,
                "{align:?} layout_rtl {layout_rtl} paragraph_rtl {paragraph_rtl}"
            );
        }
    }

    #[test]
    fn a_line_wider_than_its_box_starts_at_its_paragraphs_start() {
        // A 300-point line in a 120-point box, whatever its alignment put
        // it at (`flushed`).
        for flushed in [0.0, -40.0, 100.0] {
            // The paragraph starts at the line's own start edge.
            assert_eq!(cut_line_x(flushed, 300.0, Some(0.0), 120.0, false), 0.0);
            assert_eq!(cut_line_x(flushed, 300.0, None, 120.0, false), 0.0);
            assert_eq!(cut_line_x(flushed, 300.0, Some(300.0), 120.0, true), -180.0);
            assert_eq!(cut_line_x(flushed, 300.0, None, 120.0, true), -180.0);
            // Within the line (reordered after a paragraph of the other
            // direction): that start goes to the box's start edge.
            assert_eq!(
                cut_line_x(flushed, 300.0, Some(250.0), 120.0, false),
                -250.0
            );
            assert_eq!(cut_line_x(flushed, 300.0, Some(60.0), 120.0, true), 60.0);
        }
        // A line that fits stays where its alignment put it, never left of
        // the box.
        for rtl in [false, true] {
            for start in [None, Some(0.0), Some(100.0)] {
                assert_eq!(cut_line_x(20.0, 100.0, start, 120.0, rtl), 20.0);
                assert_eq!(cut_line_x(-0.25, 120.0, start, 120.0, rtl), 0.0);
            }
        }
    }

    /// `text` with `s` in one style, laid out in a box `width` wide.
    fn lay(mut text: AttributedText, s: &str, width: f32) -> (CoreTextEngine, TextLayout) {
        text.push(
            s,
            ResolvedTextStyle {
                font_size: Points(26.0),
                ..Default::default()
            },
        );
        let engine = CoreTextEngine::default();
        let prepared = engine.prepare(&text);
        let laid = engine.layout(&prepared, Size::new(Points(width), Points(80.0)));
        (engine, laid)
    }

    /// The x of the caret before character `offset`.
    fn caret(engine: &CoreTextEngine, layout: &TextLayout, offset: u32) -> f32 {
        engine
            .caret_rect(layout, TextPosition::new(offset, Affinity::Downstream))
            .expect("a caret")
            .origin
            .x
            .0
    }

    #[test]
    fn coretext_lines_keep_the_start_of_their_paragraph() {
        let width = 120.0;
        // (text, its natural direction is right to left)
        let texts = [
            ("Programme of the evening, live", false),
            ("برنامج المساء التجريبي الطويل", true),
            ("5 برنامج المساء التجريبي الطويل", true),
            ("תוכנית בדיקה ארוכה מאוד 4", true),
        ];
        let aligns = [
            TextAlign::Auto,
            TextAlign::Left,
            TextAlign::Center,
            TextAlign::Right,
            TextAlign::Justify,
        ];
        let modes = [
            EllipsizeMode::Clip,
            EllipsizeMode::Tail,
            EllipsizeMode::Head,
            EllipsizeMode::Middle,
        ];
        for (s, natural) in texts {
            for direction in [None, Some(false), Some(true)] {
                for layout_rtl in [false, true] {
                    for mode in modes {
                        for align in aligns {
                            let text = AttributedText {
                                max_lines: 1,
                                ellipsize: mode,
                                align,
                                writing_direction: direction,
                                rtl: layout_rtl,
                                ..Default::default()
                            };
                            let (engine, laid) = lay(text, s, width);
                            let lines = engine.lines(&laid);
                            let what = format!(
                                "{s} {direction:?} layout_rtl {layout_rtl} {mode:?} {align:?}"
                            );
                            assert_eq!(lines.len(), 1, "{what}");
                            let line = &lines[0];
                            let (left, right) = (line.x.0, line.x.0 + line.width.0);
                            let what = format!("{what}: {left}..{right}");
                            let rtl = direction.unwrap_or(natural);
                            // 0 flush left, 0.5 centered, 1 flush right.
                            let side = |rtl: bool| if rtl { 1.0 } else { 0.0 };
                            let expected = match (mode, align) {
                                (EllipsizeMode::Clip, _) => {
                                    assert!(line.width.0 > width, "{what}: wider than its box");
                                    side(rtl)
                                }
                                (_, TextAlign::Left) => 0.0,
                                (_, TextAlign::Center) => 0.5,
                                (_, TextAlign::Right) => 1.0,
                                (_, TextAlign::Auto) if layout_rtl => 1.0,
                                (_, TextAlign::Auto | TextAlign::Justify) => side(rtl),
                            };
                            if mode != EllipsizeMode::Clip {
                                assert!(line.width.0 <= width + 0.5, "{what}: fits its box");
                            }
                            // Negative for a line wider than its box
                            // flush right: it overflows the left.
                            let at = (width - line.width.0) * expected;
                            assert!((left - at).abs() < 0.5, "{what}: expected at {at}");
                            // CoreText's own caret: the text's start is in
                            // view when the paragraph runs as its content.
                            if mode == EllipsizeMode::Clip && direction.is_none_or(|d| d == natural)
                            {
                                let start = caret(&engine, &laid, 0);
                                assert!(
                                    (-0.5..=width + 0.5).contains(&start),
                                    "{what}: its start at {start} is out of view"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn an_ellipsized_line_starts_where_coretext_started_the_line_above() {
        // CoreText typesets the first line, aligned by `paragraph_key`; the
        // cut second line starts at the same edge.
        let width = 120.0;
        for s in [
            "برنامج المساء التجريبي الطويل للعائلة كلها مع الأخبار والطقس",
            "תוכנית בדיקה ארוכה מאוד עם הרבה מילים נוספות לבדיקה",
        ] {
            for align in [TextAlign::Auto, TextAlign::Right, TextAlign::Justify] {
                let text = AttributedText {
                    max_lines: 2,
                    ellipsize: EllipsizeMode::Tail,
                    align,
                    ..Default::default()
                };
                let (engine, laid) = lay(text, s, width);
                let lines = engine.lines(&laid);
                assert_eq!(lines.len(), 2, "{s} {align:?}");
                assert!(
                    (lines[1].end as usize) < s.encode_utf16().count(),
                    "{s} {align:?}: the second line is cut"
                );
                let first = caret(&engine, &laid, lines[0].start);
                let second = caret(&engine, &laid, lines[1].start);
                assert!(
                    (first - second).abs() < 0.5,
                    "{s} {align:?}: lines start at {first} and {second}"
                );
                assert!((first - width).abs() < 1.0, "{s} {align:?}: at {first}");
            }
        }
    }

    #[test]
    fn each_paragraph_of_a_clipped_text_starts_at_its_start_edge() {
        let width = 160.0;
        // (text, its paragraphs run right to left)
        for (s, rtl) in [
            ("Tonight\nبرنامج المساء التجريبي الطويل", [false, true]),
            ("برنامج\nProgramme of the evening, live", [true, false]),
        ] {
            let text = AttributedText {
                max_lines: 2,
                ellipsize: EllipsizeMode::Clip,
                ..Default::default()
            };
            let (engine, laid) = lay(text, s, width);
            let lines = engine.lines(&laid);
            assert_eq!(lines.len(), 2, "{s}");
            assert!(lines[1].width.0 > width, "{s}: the second line overflows");
            for (line, rtl) in lines.iter().zip(rtl) {
                let start = caret(&engine, &laid, line.start);
                let edge = if rtl { width } else { 0.0 };
                assert!(
                    (start - edge).abs() < 1.0,
                    "{s}: the line from {} starts at {start}",
                    line.start
                );
            }
        }
    }

    #[test]
    fn a_clipped_line_of_two_paragraphs_keeps_the_first_in_view() {
        // Clipped at a hard break, only the first paragraph draws on the
        // line and its start stays on the paragraph's start edge.
        let width = 120.0;
        for (s, rtl) in [
            ("אבג\nabc def ghi jkl mno", true),
            ("abc\nאבג דהו זחט יכל מנס", false),
        ] {
            let text = AttributedText {
                max_lines: 1,
                ellipsize: EllipsizeMode::Clip,
                ..Default::default()
            };
            let (engine, laid) = lay(text, s, width);
            let lines = engine.lines(&laid);
            assert_eq!(lines.len(), 1, "{s}");
            assert!(
                lines[0].width.0 <= width,
                "{s}: fits its box: {}",
                lines[0].width.0
            );
            let mut later = Vec::new();
            engine.range_rects(&laid, 4..20, &mut later);
            assert!(
                later.is_empty(),
                "{s}: next paragraph is not on the line: {later:?}"
            );
            let start = caret(&engine, &laid, 0);
            let edge = if rtl { width } else { 0.0 };
            assert!((start - edge).abs() < 0.5, "{s}: starts at {start}");
            let mut rects = Vec::new();
            engine.range_rects(&laid, 0..3, &mut rects);
            assert!(!rects.is_empty(), "{s}");
            for r in &rects {
                let (left, right) = (r.origin.x.0, r.origin.x.0 + r.size.width.0);
                assert!(
                    left >= -0.5 && right <= width + 0.5,
                    "{s}: its first word at {left}..{right}"
                );
            }
        }
    }
}

#[cfg(test)]
mod labels {
    use super::*;

    /// A text short for its box is measured from its frame alone: its size,
    /// and whether it is cut, are what breaking the limit's lines first
    /// gives.
    #[test]
    fn a_label_measures_as_its_broken_lines_do() {
        let engine = CoreTextEngine::default();
        let mut frames = 0;
        for s in [
            "",
            "123.456",
            "a\nb",
            "a\nb\nc",
            "ab\n",
            "WWWWWWWW",
            "中文，标点",
            "שלום 12",
            "a\u{2028}b",
        ] {
            for max_lines in [1, 2] {
                // Through the widths each fits its lines at.
                let widths = (40..600).map(|w| Some(w as f32 / 4.0));
                for width in widths.chain([None, Some(400.0)]) {
                    let mut text = AttributedText {
                        max_lines,
                        ..Default::default()
                    };
                    text.push(s, ResolvedTextStyle::default());
                    let prepared = engine.prepare(&text);
                    let at = width.map_or(CGFloat::MAX, |w| w as CGFloat);
                    let context = format!("{s:?} in {max_lines} lines {width:?} wide");
                    let end = prepared.last_line(max_lines, at).end;
                    if let Some((_, size)) = prepared.frame_of_label(at) {
                        frames += 1;
                        assert_eq!(end, prepared.length, "{context}: not cut");
                        let (_, whole) = prepared.frame_size(at).unwrap();
                        assert_eq!(size, whole, "{context}");
                    }
                    // Not taken for a label: the limit's lines are broken.
                    let mut slow = engine.prepare(&text);
                    slow.strut_size = 1.0e9;
                    assert_eq!(
                        engine.measure(&prepared, width.map(Points)),
                        engine.measure(&slow, width.map(Points)),
                        "{context}"
                    );
                }
            }
        }
        assert!(frames > 20, "{frames} measured from their frame");
    }

    #[test]
    fn colors_are_the_ones_asked_for_past_the_kept() {
        // More than are kept, twice.
        for i in (0..40u32).chain(0..40) {
            let color = Color(i << 24 | 0xff);
            let made = cg_color(color);
            // SAFETY: an RGBA color's own components.
            let red = unsafe { *CGColor::components(Some(&made)) };
            assert!((red - CGFloat::from(i) / 255.0).abs() < 1e-6, "{i}: {red}");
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

    /// Compare the cost of the truncation pre-check at varying widths.
    #[test]
    #[ignore = "native CoreText measurement benchmark"]
    fn measure_truncated_texts() {
        let engine = CoreTextEngine::default();
        let paragraph = "alpha beta gamma delta epsilon ".repeat(60);
        for (name, sample, weight, lines, mode) in [
            ("label tail", WORDS, 400, 1, EllipsizeMode::Tail),
            ("label head", WORDS, 400, 1, EllipsizeMode::Head),
            ("300 words", paragraph.as_str(), 400, 3, EllipsizeMode::Tail),
            (
                "CJK medium",
                "测试中文截断测量性能测试中文截断测量性能测试中文截断测量性能测试中文截断测量性能",
                500,
                2,
                EllipsizeMode::Tail,
            ),
            (
                "CJK 450",
                "测试中文截断测量性能测试中文截断测量性能测试中文截断测量性能测试中文截断测量性能",
                450,
                2,
                EllipsizeMode::Tail,
            ),
            (
                "CJK black",
                "测试中文截断测量性能测试中文截断测量性能测试中文截断测量性能测试中文截断测量性能",
                900,
                2,
                EllipsizeMode::Tail,
            ),
        ] {
            let mut text = AttributedText {
                max_lines: lines,
                ellipsize: mode,
                ..Default::default()
            };
            text.push(
                sample,
                ResolvedTextStyle {
                    font_size: Points(14.0),
                    font_weight: weight,
                    ..Default::default()
                },
            );
            let prepared = engine.prepare(&text);
            let measure = |n| {
                for i in 0..n {
                    std::hint::black_box(
                        engine.measure(&prepared, Some(Points(100.0 + (i % 101) as f32))),
                    );
                }
            };
            measure(2000);
            let mut times = [0.0; 5];
            for time in &mut times {
                let start = std::time::Instant::now();
                measure(2000);
                *time = start.elapsed().as_secs_f64() * 1e6 / 2000.0;
            }
            times.sort_by(f64::total_cmp);
            eprintln!("{name}: {:.2} us/measure (median of 5)", times[2]);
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
mod overflow_regressions {
    use super::*;

    /// A `whitespace-nowrap` line laid out past its 160pt box (#4205).
    fn nowrap(no_wrap: bool) -> (AttributedText, nsh_core::Bounds<Points>) {
        let mut text = AttributedText {
            no_wrap,
            ..AttributedText::default()
        };
        text.push(
            "hello world this is a long title",
            ResolvedTextStyle::default(),
        );
        let content = nsh_core::Bounds::new(
            nsh_core::Point::new(Points(4.0), Points(0.0)),
            Size::new(Points(230.4), Points(20.0)),
        );
        (text, content)
    }

    #[test]
    fn nowrap_line_past_the_box_draws_past_it_unless_the_view_clips() {
        let (text, content) = nowrap(true);
        // `overflow` visible: its layer reaches the line's end.
        assert_eq!(overflow_width(&text, content, 160.0, false), 235.0);
        // `overflow-hidden`: cut at the box.
        assert_eq!(overflow_width(&text, content, 160.0, true), 160.0);
        // A box wider than the line keeps its own width.
        assert_eq!(overflow_width(&text, content, 300.0, false), 300.0);
    }

    #[test]
    fn a_line_that_wrapped_at_a_space_hangs_it_past_its_box() {
        use nsh_core::TextEngine;
        // DiffView's first part of a soft-wrapped line (#6110): measured
        // without its trailing space, the line reaches past the box.
        let engine = super::CoreTextEngine::default();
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
        let content = nsh_core::Bounds::new(nsh_core::Point::new(Points(4.0), Points(0.0)), size);
        let box_width = (4.0 + size.width.0 as CGFloat).ceil();
        // Its layer takes the space in; one wider already does.
        assert_eq!(
            hanging_width(content, reach, box_width),
            (4.0 + reach).ceil()
        );
        assert_eq!(hanging_width(content, reach, 200.0), 200.0);
    }

    #[test]
    fn wrapping_text_keeps_its_box() {
        // Lines that wrap (or ellipsize) stay in the box, whatever their
        // box says.
        let (text, content) = nowrap(false);
        assert_eq!(overflow_width(&text, content, 160.0, false), 160.0);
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
        text.push(sample, ResolvedTextStyle::default());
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
    fn each_hard_break_after_mixed_text_has_a_caret_line() {
        let engine = CoreTextEngine::default();
        for (count, tail) in [(3, "文"), (9, "\u{200b}"), (26, "\\")] {
            let mut text = AttributedText {
                locale: nsh_core::platform::Locale::parse("en-CN"),
                ..Default::default()
            };
            text.push(
                &format!("a中{}{tail}", "\n".repeat(count)),
                ResolvedTextStyle::default(),
            );
            let prepared = engine.prepare(&text);
            let width = Points(320.0);
            let height = engine.measure(&prepared, Some(width)).height;
            let layout = engine.layout(&prepared, Size::new(width, height));
            let lines = engine.lines(&layout);
            assert_eq!(lines.len(), count + 1, "{count} breaks");
            let mut y = lines[0].y;
            for (i, line) in lines.iter().enumerate().skip(1) {
                assert_eq!(line.start, 2 + i as u32);
                let pos = TextPosition::new(line.start, Affinity::Downstream);
                let caret = engine.caret_rect(&layout, pos).expect("a caret");
                assert!(caret.origin.y > y, "break {i} of {count}");
                y = caret.origin.y;
            }
        }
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

    /// Only the CJK characters carry the language
    /// (`core_text::language_ranges`): next to Latin text they keep their
    /// variants.
    #[test]
    fn cjk_variants_hold_in_mixed_text() {
        let sample = "Hi 直骨海";
        assert_ne!(
            rasterize_line("zh-CN", sample),
            rasterize_line("zh-TW", sample)
        );
        assert_ne!(
            rasterize_line("zh-CN", sample),
            rasterize_line("ja", sample)
        );
    }
}

#[cfg(test)]
mod frame_measure {
    use nsh_core::{AttachmentAlignments, TextAlign, VerticalAlign};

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
    fn shown(laid: &LaidLines) -> Vec<String> {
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
                    l.range, l.origin, l.strut_ascent, l.break_len, l.hit_end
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
                *p.typesetting.lock().unwrap() = Typesetting::default();
                lay_out(&p, size)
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
                                                .lock()
                                                .unwrap()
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
                                            let laid = shown(&lay_out(&p, size));
                                            *p.typesetting.lock().unwrap() = Typesetting::default();
                                            let fresh = shown(&lay_out(&p, size));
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

    /// Once its lines exist a layout lets go of the framesetter, string
    /// and measuring frame it shares with its [`Prepared`], so dropping the
    /// prepared text (as the core does once it is laid out) frees them,
    /// and every answer about the text still comes from its lines.
    #[test]
    fn a_laid_layout_releases_what_typeset_it() {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            ..Default::default()
        };
        for (max_lines, width) in [(0, 120.0), (1, 60.0)] {
            let mut t = AttributedText {
                max_lines,
                ellipsize: EllipsizeMode::Tail,
                ..Default::default()
            };
            t.push(
                "The quick brown fox jumps over the lazy dog.\nSecond",
                style,
            );
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(Points(width)));
            // The same text laid out from a prepared text kept alive.
            let twin = engine.prepare(&t);
            engine.measure(&twin, Some(Points(width)));
            let expected = engine.layout(&twin, size);

            let layout = engine.layout(&p, size);
            let laid = layout.downcast::<CoreTextLayout>().unwrap();
            let framesetter = p.framesetter.clone();
            let typesetting = p.typesetting.clone();
            drop(p);
            // Ours and the layout's, until its lines are made.
            assert_eq!(std::sync::Arc::strong_count(&typesetting), 2);
            let retained = framesetter.retain_count();

            assert_eq!(
                shown(laid),
                shown(expected.downcast::<CoreTextLayout>().unwrap())
            );
            assert!(laid.source.lock().unwrap().is_none());
            assert_eq!(std::sync::Arc::strong_count(&typesetting), 1);
            assert!(
                framesetter.retain_count() < retained,
                "{} of {retained}",
                framesetter.retain_count()
            );

            // Hit tests, carets and range rects read only the lines.
            for (x, y) in [(0.0, 0.0), (30.0, 8.0), (500.0, 30.0), (-5.0, 100.0)] {
                let point = Point::new(Points(x), Points(y));
                assert_eq!(
                    engine.hit_test(&layout, point),
                    engine.hit_test(&expected, point)
                );
            }
            for offset in [0, 5, 20, 44, 50] {
                let position = TextPosition::new(offset, Affinity::Upstream);
                assert_eq!(
                    engine.caret_rect(&layout, position),
                    engine.caret_rect(&expected, position)
                );
            }
            let (mut rects, mut twin_rects) = (Vec::new(), Vec::new());
            engine.range_rects(&layout, 2..30, &mut rects);
            engine.range_rects(&expected, 2..30, &mut twin_rects);
            assert_eq!(rects, twin_rects);
        }
    }

    /// A text with attachments is laid out at once, so its layout holds
    /// no source even while its prepared text lives on.
    #[test]
    fn a_layout_with_attachments_releases_its_source_at_once() {
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(14.0),
            ..Default::default()
        };
        let mut t = AttributedText::default();
        let mut a = AttachmentAlignments::default();
        t.push("before ", style);
        a.push(
            &mut t,
            Size::new(Points(20.0), Points(30.0)),
            VerticalAlign::Middle,
            style,
        );
        t.push(" after", style);
        let p = prepare_options(&engine, &t, &a, None);
        let layout = engine.layout(&p, engine.measure(&p, None));
        let laid = layout.downcast::<CoreTextLayout>().unwrap();
        assert!(laid.source.lock().unwrap().is_none());
        assert_eq!(std::sync::Arc::strong_count(&p.typesetting), 1);
        assert_eq!(engine.attachments(&layout).len(), 1);
        assert!(engine.attachments(&layout)[0].is_some());
    }

    /// Threads reading a layout for the first time at once (the main
    /// thread drawing, a raster thread painting) share one set of lines.
    #[test]
    fn threads_reading_a_layout_at_once_share_its_lines() {
        let engine = CoreTextEngine::default();
        let mut t = AttributedText::default();
        t.push(
            "Several threads read this text's lines for the first time at once.",
            ResolvedTextStyle {
                font_size: Points(14.0),
                ..Default::default()
            },
        );
        for _ in 0..50 {
            let p = engine.prepare(&t);
            let layout = engine.layout(&p, engine.measure(&p, Some(Points(90.0))));
            drop(p);
            let lines: Vec<usize> = std::thread::scope(|scope| {
                let readers: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            let laid = layout.downcast::<CoreTextLayout>().unwrap();
                            std::ptr::from_ref(&laid.lines[0]) as usize
                        })
                    })
                    .collect();
                readers.into_iter().map(|r| r.join().unwrap()).collect()
            });
            assert!(lines.windows(2).all(|w| w[0] == w[1]), "{lines:?}");
            let laid = layout.downcast::<CoreTextLayout>().unwrap();
            assert!(laid.source.lock().unwrap().is_none());
        }
    }

    /// The memory 15,000 laid-out short texts keep once their prepared
    /// texts are dropped (as the core drops them after layout). The
    /// baseline also keeps each text's framesetter, string and measuring
    /// frame, as layouts did before they let them go. Run each in its own
    /// process:
    /// NSH_TEXT_RETENTION_BASELINE=1 cargo test --release -p nsh-platform-macos --lib bench_text_layout_retention -- --ignored --nocapture
    /// cargo test --release -p nsh-platform-macos --lib bench_text_layout_retention -- --ignored --nocapture
    #[test]
    #[ignore = "15,000-text malloc retention benchmark"]
    fn bench_text_layout_retention() {
        const TEXTS: usize = 15_000;
        let baseline = std::env::var_os("NSH_TEXT_RETENTION_BASELINE").is_some();
        let in_use = || {
            // SAFETY: plain integer fields.
            let mut stats: libc::malloc_statistics_t = unsafe { std::mem::zeroed() };
            // SAFETY: a null zone sums every zone into valid writable storage.
            unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
            (stats.size_in_use, stats.blocks_in_use)
        };
        let engine = CoreTextEngine::default();
        let style = ResolvedTextStyle {
            font_size: Points(13.0),
            ..Default::default()
        };
        let text = |i: usize| {
            let mut t = AttributedText::default();
            t.push(
                &format!(
                    "Row {i} \u{b7} AAPL 189.{:02} +{}.{}%",
                    i % 100,
                    i % 7,
                    i % 10
                ),
                style,
            );
            t
        };
        let mut layouts = Vec::with_capacity(TEXTS);
        let mut kept = Vec::with_capacity(if baseline { TEXTS } else { 0 });
        // Fonts and paragraph styles are cached once for every text.
        let warm = engine.prepare(&text(TEXTS));
        let _ = engine
            .layout(&warm, engine.measure(&warm, Some(Points(200.0))))
            .downcast::<CoreTextLayout>()
            .map(|l| l.lines.len());
        drop(warm);
        let (start, start_blocks) = in_use();
        objc2::rc::autoreleasepool(|_| {
            for i in 0..TEXTS {
                let p = engine.prepare(&text(i));
                let layout = engine.layout(&p, engine.measure(&p, Some(Points(200.0))));
                std::hint::black_box(layout.downcast::<CoreTextLayout>().unwrap().lines.len());
                if baseline {
                    kept.push((
                        p.framesetter.clone(),
                        p.string.clone(),
                        p.typesetting.clone(),
                    ));
                }
                layouts.push(layout);
            }
        });
        let (end, end_blocks) = in_use();
        let bytes = end.saturating_sub(start);
        println!(
            "baseline={baseline} texts={TEXTS} in_use_mib={:.2} bytes_per_text={} blocks_per_text={:.1}",
            bytes as f64 / 1048576.0,
            bytes / TEXTS,
            end_blocks.saturating_sub(start_blocks) as f64 / TEXTS as f64
        );
        std::hint::black_box((&layouts, &kept));
    }
}

#[cfg(test)]
mod font_cache {
    use std::time::Instant;

    use rustc_hash::FxHashMap;

    use super::*;

    /// Fonts asked for every frame beside one whose `fontSize` animates (a
    /// new font every frame), through a cache cleared when full (as it was)
    /// and through two generations (as it is): how many fonts each makes,
    /// and in how long.
    ///
    /// `cargo test --release -p nsh-platform-macos --lib bench_font_cache -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_font_cache_with_an_animated_font_size() {
        let steady: Vec<ResolvedTextStyle> = (0..24)
            .map(|i| ResolvedTextStyle {
                font_size: Points(10.0 + i as f32),
                font_weight: if i % 2 == 0 { 400 } else { 700 },
                ..Default::default()
            })
            .collect();
        let frames: u32 = 2000;
        let animated = |frame: u32| ResolvedTextStyle {
            font_size: Points(40.0 + frame as f32 * 0.01),
            ..Default::default()
        };

        let start = Instant::now();
        let mut cleared: FxHashMap<FontKey, CFRetained<CTFont>> = FxHashMap::default();
        let mut cleared_made = 0;
        for frame in 0..frames {
            let moving = animated(frame);
            for style in steady.iter().chain(std::iter::once(&moving)) {
                let key = FontCache::key(style);
                if !cleared.contains_key(&key) {
                    if cleared.len() >= 64 {
                        cleared.clear();
                    }
                    cleared.insert(key, make_font(style));
                    cleared_made += 1;
                }
                std::hint::black_box(&cleared[&key]);
            }
        }
        let cleared_time = start.elapsed();

        let start = Instant::now();
        let mut generations: Generations<FontKey, CFRetained<CTFont>, 64> = Generations::default();
        let mut generations_made = 0;
        for frame in 0..frames {
            let moving = animated(frame);
            for style in steady.iter().chain(std::iter::once(&moving)) {
                std::hint::black_box(generations.get_or_insert_with(FontCache::key(style), || {
                    generations_made += 1;
                    make_font(style)
                }));
            }
        }
        let generations_time = start.elapsed();

        println!(
            "{frames} frames of {} steady fonts and an animated size: cleared when full, \
             {cleared_made} fonts made in {cleared_time:?}; two generations, \
             {generations_made} made in {generations_time:?}",
            steady.len()
        );
        assert!(generations_made < cleared_made);
    }
}

#[cfg(test)]
mod fit_content {
    use nsh_core::{Core, MountItem, Op, ROOT_ID, Style, StylePatch, StyleValue, Tag};

    use super::*;

    /// The first offsets of the lines `words` (20 points) is drawn in, and
    /// its frame's size, absolutely placed `left` points into a view of no
    /// size: the room it has is that view's zero width less `left` (#5252).
    fn drawn(words: &str, left: f32) -> (Vec<u32>, Size<Points>) {
        let mut core = Core::new(
            CoreTextEngine::default(),
            Size::new(Points(320.0), Points(480.0)),
        );
        let style = |id, props: &[(&str, StyleValue<'_>)]| {
            let mut style = Box::<Style>::default();
            let mut patch = StylePatch::default();
            for &(key, value) in props {
                patch.set(&mut style, key, value).unwrap();
            }
            Op::SetStyle { id, style, patch }
        };
        let ops = vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::Create {
                id: 3,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: words.into(),
            },
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            style(
                2,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("top", StyleValue::Number(0.0)),
                    ("left", StyleValue::Number(0.0)),
                ],
            ),
            style(
                3,
                &[
                    ("position", StyleValue::Str("absolute")),
                    ("top", StyleValue::Number(24.0)),
                    ("left", StyleValue::Number(left)),
                    ("fontSize", StyleValue::Number(20.0)),
                ],
            ),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ];
        for op in ops {
            core.apply(op).unwrap();
        }
        let batch = core.commit().unwrap();
        let mut starts = None;
        let mut size = None;
        for item in &batch.items {
            match item {
                MountItem::Text { id: 3, layout, .. } => {
                    starts = Some(
                        CoreTextEngine::default()
                            .lines(layout)
                            .iter()
                            .map(|line| line.start)
                            .collect(),
                    );
                }
                MountItem::Frame { id: 3, frame } => size = Some(frame.size),
                _ => {}
            }
        }
        (starts.expect("text"), size.expect("frame"))
    }

    /// A text sized by its content, given less room than its longest word
    /// (none, 1 and 8 points, where a frame breaks between characters), is
    /// as wide as that word as CoreText measures it on its own, and its
    /// frame breaks no word.
    #[test]
    fn a_text_sized_by_its_content_keeps_its_words_whole() {
        // Room for all of it: the sizes to compare with.
        let (_, event) = drawn("event", -300.0);
        let (_, hello) = drawn("hello", -300.0);
        let (_, world) = drawn("world", -300.0);
        let (_, han) = drawn("你", -300.0);
        for left in [48.0, -1.0, -8.0] {
            assert_eq!(drawn("event", left), (vec![0], event), "left {left}");
            let (starts, size) = drawn("hello world", left);
            assert_eq!(starts, [0, 6], "left {left}");
            assert_eq!(size.width, hello.width.max(world.width), "left {left}");
            let (starts, size) = drawn("你好世界", left);
            assert_eq!(starts, [0, 1, 2, 3], "left {left}");
            assert_eq!(size.width, han.width, "left {left}");
        }
    }
}

#[cfg(test)]
mod selection_layer_tests {
    use std::{
        rc::Rc,
        sync::{Arc, Mutex, MutexGuard},
    };

    use nsh_core::{
        AttributedText, Bounds, Color, MountBatch, MountItem, Point, Points, ROOT_ID,
        ResolvedTextStyle, Size, TextBackground, TextEngine, ViewKind, ViewStyle,
    };
    use nsh_engine::Environment;
    use objc2::MainThreadMarker;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextGetBytesPerRow, CGBitmapContextGetData,
        CGBitmapContextGetHeight, CGBitmapContextGetWidth, CGColorSpace, CGImageAlphaInfo,
        CGImageByteOrderInfo, CGPath, kCGColorSpaceSRGB,
    };
    use objc2_quartz_core::CALayer;

    use super::{CoreTextEngine, UNIT_RECT, is_below_in_host, raster, set_area_range};

    fn lock_detached() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mounted_surface(width: f32, height: f32) -> Rc<crate::surface::Surface> {
        // SAFETY: detached view hierarchy confined to the test thread.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let surface = crate::surface::Surface::detached_for_tests(mtm, Environment::default());
        surface.root.set_test_top_shown(true);
        let frame = CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64));
        surface.root.ns().setFrame(frame);
        surface.root.state_mut().frame =
            Bounds::new(Point::default(), Size::new(Points(width), Points(height)));
        surface
    }

    fn submit(
        surface: &Rc<crate::surface::Surface>,
        batch: &MountBatch,
        state: &mut raster::State,
    ) {
        let rasters = raster::prerender(batch, 2.0, state);
        {
            let mut mounter = surface.mounter.borrow_mut();
            mounter.rasters = rasters;
            mounter.begin_batch(&batch.items);
            for item in &batch.items {
                mounter.apply(surface, item);
            }
            mounter.end_batch(surface);
        }
        surface.revisit();
    }

    fn frame_item(id: u32, x: f32, y: f32, w: f32, h: f32) -> MountItem {
        MountItem::Frame {
            id,
            frame: Bounds::new(
                Point::new(Points(x), Points(y)),
                Size::new(Points(w), Points(h)),
            ),
        }
    }

    fn render_bgra(layer: &CALayer) -> (usize, usize, Vec<u8>) {
        let size = layer.bounds().size;
        let (w, h) = (
            size.width.ceil().max(1.0) as usize,
            size.height.ceil().max(1.0) as usize,
        );
        // SAFETY: CoreGraphics constant and owned bitmap context.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
        let cx = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                w,
                h,
                8,
                w * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
            )
        }
        .expect("bitmap context");
        layer.renderInContext(&cx);
        let stride = CGBitmapContextGetBytesPerRow(Some(&cx));
        let width = CGBitmapContextGetWidth(Some(&cx));
        let height = CGBitmapContextGetHeight(Some(&cx));
        let ptr = CGBitmapContextGetData(Some(&cx)).cast::<u8>();
        assert!(!ptr.is_null());
        // SAFETY: `cx` owns `height * stride` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, height * stride) };
        let mut out = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            let start = row * stride;
            out.extend_from_slice(&bytes[start..start + width * 4]);
        }
        (width, height, out)
    }

    fn has_pure_red_glyph_and_blue_selection(
        width: usize,
        bgra: &[u8],
        x_range: std::ops::Range<usize>,
        y_range: std::ops::Range<usize>,
    ) -> (bool, bool) {
        let mut pure_red = false;
        let mut blue_tint = false;
        for y in y_range {
            for x in x_range.clone() {
                let i = (y * width + x) * 4;
                let (b, g, r, a) = (bgra[i], bgra[i + 1], bgra[i + 2], bgra[i + 3]);
                if a >= 245 && r >= 235 && g <= 15 && b <= 15 {
                    pure_red = true;
                }
                if a >= 30 && b > r.saturating_add(20) {
                    blue_tint = true;
                }
            }
        }
        (pure_red, blue_tint)
    }

    /// Selection highlight must composite strictly behind text glyphs in every
    /// rendering path: leaf `Text` (below content layer in parent), non-leaf
    /// `Text` (at `decor::BEHIND * 0.75`), and inline span-background `Text`
    /// (inline `paint()` fallback between span backgrounds and glyphs).
    #[test]
    fn selection_composites_behind_glyphs_for_leaf_non_leaf_and_span_backgrounds() {
        let _lock = lock_detached();
        let engine = CoreTextEngine::default();
        let surface = mounted_surface(300.0, 200.0);
        let mut state = raster::State::default();

        const LEAF_HOST: u32 = 9;
        const LEAF: u32 = 10;
        const NON_LEAF: u32 = 11;
        const SPAN_BG: u32 = 12;

        let make_text = |id: u32, with_span_bg: bool| -> MountItem {
            let mut text = AttributedText::default();
            text.push(
                "MMMMM",
                ResolvedTextStyle {
                    font_size: Points(20.0),
                    line_height: Points(28.0),
                    color: Color::rgba(255, 0, 0, 255),
                    background: with_span_bg.then_some(TextBackground {
                        color: Color::rgba(220, 220, 220, 255),
                        radius: Points(0.0),
                        node: 99,
                        top: Points(0.0),
                        bottom: Points(0.0),
                    }),
                    ..ResolvedTextStyle::default()
                },
            );
            let text = Arc::new(text);
            let prepared = engine.prepare(&text);
            let size = engine.measure(&prepared, Some(Points(200.0)));
            let layout = engine.layout(&prepared, size);
            MountItem::Text {
                id,
                text,
                layout,
                content: Bounds::new(Point::default(), size),
            }
        };

        let mut non_leaf_style = Box::<ViewStyle>::default();
        non_leaf_style.background_color = Color::rgba(255, 255, 255, 255);

        let batch = MountBatch {
            items: vec![
                MountItem::Create {
                    id: LEAF_HOST,
                    kind: ViewKind::View,
                },
                frame_item(LEAF_HOST, 0.0, 0.0, 200.0, 32.0),
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: LEAF_HOST,
                    before: None,
                },
                MountItem::Create {
                    id: LEAF,
                    kind: ViewKind::Text,
                },
                frame_item(LEAF, 0.0, 0.0, 200.0, 32.0),
                MountItem::Insert {
                    parent: LEAF_HOST,
                    child: LEAF,
                    before: None,
                },
                make_text(LEAF, false),
                MountItem::Create {
                    id: NON_LEAF,
                    kind: ViewKind::Text,
                },
                frame_item(NON_LEAF, 0.0, 40.0, 200.0, 32.0),
                MountItem::ViewStyle {
                    id: NON_LEAF,
                    style: non_leaf_style,
                },
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: NON_LEAF,
                    before: None,
                },
                make_text(NON_LEAF, false),
                MountItem::Create {
                    id: SPAN_BG,
                    kind: ViewKind::Text,
                },
                frame_item(SPAN_BG, 0.0, 80.0, 200.0, 32.0),
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: SPAN_BG,
                    before: None,
                },
                make_text(SPAN_BG, true),
            ],
        };
        submit(&surface, &batch, &mut state);

        let leaf_host = surface
            .mounter
            .borrow()
            .views
            .get(&LEAF_HOST)
            .unwrap()
            .clone();
        let leaf = surface.mounter.borrow().views.get(&LEAF).unwrap().clone();
        let non_leaf = surface
            .mounter
            .borrow()
            .views
            .get(&NON_LEAF)
            .unwrap()
            .clone();
        let span_bg = surface
            .mounter
            .borrow()
            .views
            .get(&SPAN_BG)
            .unwrap()
            .clone();
        assert!(leaf.is_leaf_layer(), "bare text should be a leaf layer");
        assert!(
            !non_leaf.is_leaf_layer(),
            "styled text should not be a leaf"
        );

        let leaf_content = leaf.shown_layer().expect("leaf content layer");
        assert_ne!(
            leaf_content.contentsRect(),
            UNIT_RECT,
            "leaf text starts in shared off-thread IOSurface atlas"
        );

        // Select all three texts.
        set_area_range(&leaf, Some((0, 5)));
        set_area_range(&non_leaf, Some((0, 5)));
        set_area_range(&span_bg, Some((0, 5)));

        // 1. Leaf text: selection layer lives in parent strictly below content
        // layer, atlas stays intact, and glyphs remain pure unwashed red.
        let leaf_sel = leaf
            .state()
            .text
            .as_ref()
            .unwrap()
            .selection_layer
            .borrow()
            .clone()
            .expect("leaf selection layer");
        let leaf_host_layer = leaf_host.ns().layer().expect("leaf host layer");
        assert!(
            is_below_in_host(&leaf_host_layer, &leaf_sel, &leaf_content),
            "leaf selection layer must sit strictly below content layer in parent"
        );
        assert_ne!(
            leaf_content.contentsRect(),
            UNIT_RECT,
            "selecting leaf text must not evict its off-thread IOSurface atlas"
        );
        assert!(
            !leaf_content.needsDisplay(),
            "selecting leaf text must not invalidate its glyph layer"
        );
        let (lw, _, leaf_px) = render_bgra(&leaf_host_layer);
        let (red, blue) = has_pure_red_glyph_and_blue_selection(lw, &leaf_px, 0..140, 0..32);
        assert!(
            red,
            "leaf glyphs must stay pure unwashed red above selection"
        );
        assert!(blue, "leaf selection tint must appear behind glyphs");

        // 2. Non-leaf text: selection layer sits at decor::BEHIND * 0.75 behind
        // content layer, and glyphs remain pure unwashed red.
        let non_leaf_sel = non_leaf
            .state()
            .text
            .as_ref()
            .unwrap()
            .selection_layer
            .borrow()
            .clone()
            .expect("non-leaf selection layer");
        assert!(
            non_leaf_sel.zPosition() < crate::decor::BEHIND / 2.0,
            "non-leaf selection layer must sit strictly behind content layer"
        );
        let non_leaf_layer = non_leaf.ns().layer().expect("non-leaf layer");
        let (nw, _, nl_px) = render_bgra(&non_leaf_layer);
        let (red, blue) = has_pure_red_glyph_and_blue_selection(nw, &nl_px, 0..140, 0..32);
        assert!(
            red,
            "non-leaf glyphs must stay pure unwashed red above selection"
        );
        assert!(blue, "non-leaf selection tint must appear behind glyphs");

        // 3. Inline span-background text: falls back to inline paint() so
        // paint order remains span background -> selection -> pure red glyphs.
        assert!(
            !span_bg.state().text.as_ref().unwrap().has_selection_layer(),
            "inline span-background text must paint selection inline, not over glyphs"
        );
        let span_content = span_bg.shown_layer().expect("span content layer");
        span_content.displayIfNeeded();
        let (sw, _, span_px) = render_bgra(&span_content);
        let (red, blue) = has_pure_red_glyph_and_blue_selection(sw, &span_px, 0..140, 0..28);
        assert!(red, "span-background glyphs must stay pure unwashed red");
        assert!(
            blue,
            "selection tint must paint over inline span background"
        );
    }

    /// Selecting a wrapped line's hanging trailing space (#6110) must extend
    /// the dedicated selection `CAShapeLayer` past the text box width without
    /// invalidating the glyph layer.
    #[test]
    fn hanging_whitespace_selection_extends_selection_layer_past_box() {
        let _lock = lock_detached();
        let engine = CoreTextEngine::default();
        let surface = mounted_surface(300.0, 200.0);
        let mut state = raster::State::default();

        const TEXT_ID: u32 = 20;
        let mut text = AttributedText::default();
        text.push(
            "time zone ",
            ResolvedTextStyle {
                font_size: Points(13.0),
                ..ResolvedTextStyle::default()
            },
        );
        let text = Arc::new(text);
        let prepared = engine.prepare(&text);
        let size = engine.measure(&prepared, None);
        let layout = engine.layout(&prepared, size);
        let box_width = size.width.0.ceil() as f64;

        let batch = MountBatch {
            items: vec![
                MountItem::Create {
                    id: TEXT_ID,
                    kind: ViewKind::Text,
                },
                frame_item(
                    TEXT_ID,
                    0.0,
                    0.0,
                    size.width.0.ceil(),
                    size.height.0.ceil().max(20.0),
                ),
                MountItem::Insert {
                    parent: ROOT_ID,
                    child: TEXT_ID,
                    before: None,
                },
                MountItem::Text {
                    id: TEXT_ID,
                    text,
                    layout,
                    content: Bounds::new(Point::default(), size),
                },
            ],
        };
        submit(&surface, &batch, &mut state);

        let view = surface
            .mounter
            .borrow()
            .views
            .get(&TEXT_ID)
            .unwrap()
            .clone();
        let content_layer = view.shown_layer().expect("content layer");
        set_area_range(&view, Some((0, 10)));

        assert!(
            !content_layer.needsDisplay(),
            "selecting hanging whitespace must not redraw the glyph layer"
        );
        let sel_layer = view
            .state()
            .text
            .as_ref()
            .unwrap()
            .selection_layer
            .borrow()
            .clone()
            .expect("selection layer");
        assert!(
            sel_layer.bounds().size.width > box_width + 2.0,
            "selection layer bounds ({}) must extend past box width ({box_width}) for hanging trailing space",
            sel_layer.bounds().size.width
        );
        let path = sel_layer.path().expect("selection CGPath");
        let bbox = CGPath::bounding_box(Some(&path));
        assert!(
            bbox.origin.x + bbox.size.width > box_width + 2.0,
            "selection path max_x ({}) must cover hanging trailing space past {box_width}",
            bbox.origin.x + bbox.size.width
        );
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
