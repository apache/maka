//! DirectWrite text engine (engine thread) and text drawing (main thread).
//!
//! Text is typeset once, on the engine thread, with DirectWrite's shared
//! factory (free-threaded). Each prepared text keeps an `IDWriteTextLayout`
//! that measuring re-breaks at every width asked for (no reshaping); the
//! final layout ([`WinLayout`]) is plain data: per glyph run the font face,
//! glyph ids, advances and offsets, and the UTF-16 offset of each glyph's
//! cluster, recorded by drawing the layout into a text renderer of our own
//! ([`Recorder`]). The main thread draws those runs with Direct2D
//! (`DrawGlyphRun`) where the engine put them, so what was measured is what
//! is drawn, and hit-tests them for selections and links.
//!
//! Line heights follow Pango's (and so the Linux backend's) model rather
//! than DirectWrite's: each span is as tall as its own font's ascent and
//! descent (a fallback font for CJK or emoji does not grow the line), an
//! explicit `lineHeight` spreads evenly above and below it, and an
//! attachment stands on the baseline. DirectWrite only breaks lines: it
//! lays them out on a fixed pitch ([`PITCH`]), which makes its own height
//! limit cut after exactly `numberOfLines` lines, and the lines are stacked
//! again from the spans they hold.
//!
//! Colors and decorations are not part of a layout: they are read from the
//! drawn text's spans, per glyph cluster, so the core keeps a layout for a
//! text that only differs in its colors
//! (`TextEngine::draws_colors_from_text`).

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::VecDeque,
    ffi::c_void,
    path::Path,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::{
    Affinity, AttributedText, Bounds, Color, DecorationStyle, EllipsizeMode, EventKind, FontFamily,
    Points, ResolvedTextStyle, Size, TextAlign, TextEngine, TextLayout, TextLine, TextPosition,
    TextSpan, geometry::px,
};
use rustc_hash::{FxHashMap, FxHashSet};
use windows::{
    Win32::{
        Foundation::{DWRITE_E_NOCOLOR, HANDLE, HWND},
        Graphics::{
            Direct2D::{
                CLSID_D2D1Shadow,
                Common::{D2D1_COLOR_F, D2D1_COMPOSITE_MODE_SOURCE_OVER},
                D2D1_ANTIALIAS_MODE_ALIASED, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND,
                D2D1_COMBINE_MODE_INTERSECT, D2D1_DASH_STYLE_CUSTOM, D2D1_DASH_STYLE_SOLID,
                D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_LINE_JOIN_ROUND, D2D1_PROPERTY_TYPE_FLOAT, D2D1_PROPERTY_TYPE_VECTOR4,
                D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION, D2D1_SHADOW_PROP_COLOR,
                D2D1_STROKE_STYLE_PROPERTIES1, D2D1_STROKE_TRANSFORM_TYPE_NORMAL, ID2D1Brush,
                ID2D1DeviceContext, ID2D1Effect, ID2D1SolidColorBrush, ID2D1StrokeStyle1,
            },
            DirectWrite::{
                DWRITE_BREAK_CONDITION, DWRITE_BREAK_CONDITION_NEUTRAL, DWRITE_FONT_AXIS_TAG,
                DWRITE_FONT_AXIS_VALUE, DWRITE_FONT_FEATURE, DWRITE_FONT_FEATURE_TAG,
                DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE,
                DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
                DWRITE_GLYPH_OFFSET, DWRITE_GLYPH_RUN, DWRITE_GLYPH_RUN_DESCRIPTION,
                DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_HIT_TEST_METRICS,
                DWRITE_INFORMATIONAL_STRING_WIN32_FAMILY_NAMES, DWRITE_INLINE_OBJECT_METRICS,
                DWRITE_LINE_METRICS, DWRITE_LINE_SPACING_METHOD_UNIFORM, DWRITE_MATRIX,
                DWRITE_MEASURING_MODE, DWRITE_MEASURING_MODE_NATURAL, DWRITE_OVERHANG_METRICS,
                DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_READING_DIRECTION,
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
                DWRITE_RENDERING_MODE_ALIASED, DWRITE_RENDERING_MODE_DEFAULT,
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_STRIKETHROUGH,
                DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_JUSTIFIED, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
                DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                DWRITE_TRIMMING_GRANULARITY_NONE, DWRITE_UNDERLINE, DWRITE_UNICODE_RANGE,
                DWRITE_WORD_WRAPPING_EMERGENCY_BREAK, DWRITE_WORD_WRAPPING_NO_WRAP,
                IDWriteFactory2, IDWriteFactory6, IDWriteFont, IDWriteFontCollection,
                IDWriteFontCollection2, IDWriteFontFace, IDWriteFontFace2, IDWriteFontFallback,
                IDWriteFontFile, IDWriteInMemoryFontFileLoader, IDWriteInlineObject,
                IDWriteInlineObject_Impl, IDWriteLocalizedStrings, IDWriteNumberSubstitution,
                IDWritePixelSnapping_Impl, IDWriteRenderingParams, IDWriteRenderingParams1,
                IDWriteRenderingParams2, IDWriteTextAnalysisSource, IDWriteTextAnalysisSource_Impl,
                IDWriteTextFormat, IDWriteTextFormat1, IDWriteTextLayout, IDWriteTextLayout1,
                IDWriteTextLayout4, IDWriteTextRenderer, IDWriteTextRenderer_Impl,
                IDWriteTypography,
            },
            Gdi::{
                AddFontMemResourceEx, AddFontResourceExW, FR_PRIVATE, HMONITOR,
                MONITOR_DEFAULTTONEAREST, MonitorFromWindow,
            },
        },
    },
    core::{BOOL, HSTRING, IUnknown, Interface, PCWSTR, Ref, implement},
};
use windows_core::ComObjectInterface;
use windows_numerics::{Matrix3x2, Vector2};

use crate::{
    gfx::Gfx,
    render::{DrawCx, rect_f},
    view::{NshView, ViewState},
};

mod font_set;
mod grown;

/// The line pitch DirectWrite lays lines out on, and the baseline in each
/// line: any constant works, since lines are stacked again from their
/// spans; a fixed pitch makes `numberOfLines` lines exactly
/// `numberOfLines * PITCH` tall for DirectWrite's height limit (and its
/// ellipsis).
const PITCH: f32 = 1024.0;
const PITCH_BASELINE: f32 = 768.0;

/// "No limit" for DirectWrite's layout box.
const UNBOUNDED: f32 = 1.0e9;
/// "No limit" for widths: small enough that positions measured from the
/// right (right-to-left, centered text) keep their fractions in an `f32`.
const UNBOUNDED_WIDTH: f32 = 8192.0;

/// Cap height and x height (in ems) of fonts whose tables do not say.
const CAP_HEIGHT: f32 = 0.7;
const X_HEIGHT: f32 = 0.5;

/// Unicode variation selectors and joiners for emoji / text presentation.
const VS_TEXT: u16 = 0xFE0E;
const VS_EMOJI: u16 = 0xFE0F;
const ZWJ: u16 = 0x200D;
const COMBINING_KEYCAP: u16 = 0x20E3;

/// Ascent and descent (ems) when no font can be found at all.
const DEFAULT_METRICS: Metrics = Metrics {
    ascent: 1.07,
    descent: 0.26,
    cap: CAP_HEIGHT,
    x: X_HEIGHT,
};

/// A DirectWrite object shared between threads.
pub(crate) struct Shared<T>(pub(crate) T);

// SAFETY: the objects wrapped are those of DirectWrite's shared factory
// (font faces, files, collections, loaders), which are free-threaded;
// faces and collections are immutable once made.
unsafe impl<T> Send for Shared<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for Shared<T> {}

// --- Custom fonts ---------------------------------------------------------------------

/// Fonts registered by any engine (`register_font` or `register_font_file`):
/// one collection every engine searches before the system's.
struct Registry {
    /// The loader of in-memory font files (registered once with the
    /// shared factory).
    loader: Option<IDWriteInMemoryFontFileLoader>,
    /// Hashes of the registered files' data.
    files: Vec<u64>,
    /// The faces of all of them, the last registered first.
    faces: Option<font_set::Faces>,
    /// The families of `faces`.
    collection: Option<IDWriteFontCollection2>,
    /// Process-private GDI font handles for windowless RichEdit (`<Input>`),
    /// kept alive for the process lifetime.
    gdi_handles: Vec<HANDLE>,
    /// Lowercased family names successfully loaded into GDI via
    /// `AddFontMemResourceEx` or `AddFontResourceExW`.
    gdi_families: Option<FxHashSet<String>>,
}

static REGISTRY: Mutex<Shared<Registry>> = Mutex::new(Shared(Registry {
    loader: None,
    files: Vec::new(),
    faces: None,
    collection: None,
    gdi_handles: Vec::new(),
    gdi_families: None,
}));

/// Bumped when a font is registered: engines resolve families again.
static FONT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// The current generation of registered custom fonts.
pub(crate) fn font_generation() -> u64 {
    FONT_GENERATION.load(Ordering::Acquire)
}

/// The tests share the process's registered fonts: each registration holds this
/// exclusively, a test that needs the fonts to stay the same holds it shared.
#[cfg(test)]
static TEST_FONTS: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Keeps parallel tests from registering a font until dropped. A test holds
/// one at a time, and registers none itself meanwhile (it would wait forever).
#[cfg(test)]
pub(crate) fn hold_fonts() -> std::sync::RwLockReadGuard<'static, ()> {
    TEST_FONTS.read().unwrap_or_else(|e| e.into_inner())
}

/// Waits until no test holds the fonts, and keeps them from it until dropped.
#[cfg(test)]
fn hold_fonts_exclusive() -> std::sync::RwLockWriteGuard<'static, ()> {
    TEST_FONTS.write().unwrap_or_else(|e| e.into_inner())
}

fn hash(data: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    data.hash(&mut hasher);
    hasher.finish()
}

/// Records every family name of the font or font collection in `data` as
/// registered in GDI.
fn record_gdi_families(r: &mut Registry, data: &[u8]) {
    let Ok(fonts) = skrifa::raw::FileRef::new(data) else {
        return;
    };
    let set = r.gdi_families.get_or_insert_with(FxHashSet::default);
    for font in fonts.fonts().flatten() {
        for s in font_family_names(&font) {
            set.insert(s.to_lowercase());
        }
    }
}

/// Exposes `data` to GDI privately via `AddFontMemResourceEx` so windowless
/// RichEdit (`<Input>`) can resolve process-private memory fonts. A GDI
/// rejection never fails DirectWrite registration.
fn register_gdi_mem(r: &mut Registry, data: &[u8]) {
    let Ok(len) = u32::try_from(data.len()) else {
        return;
    };
    let mut installed = 0u32;
    // SAFETY: `AddFontMemResourceEx` copies `data` into session memory and
    // writes the installed count to our local `u32`.
    let handle = unsafe {
        AddFontMemResourceEx(
            data.as_ptr().cast(),
            len,
            None,
            (&raw mut installed).cast_const(),
        )
    };
    if !handle.is_invalid() && installed > 0 {
        r.gdi_handles.push(handle);
        record_gdi_families(r, data);
    } else {
        log::debug!("GDI AddFontMemResourceEx could not register custom font");
    }
}

/// Exposes the font file at `wide` to GDI privately via `AddFontResourceExW`
/// so windowless RichEdit (`<Input>`) can resolve it without copying bytes
/// into session memory, falling back to [`register_gdi_mem`] if GDI rejects
/// the path. A GDI rejection never fails DirectWrite registration.
fn register_gdi_file_or_mem(r: &mut Registry, wide: &HSTRING, data: &[u8]) {
    // SAFETY: `wide` is a live null-terminated UTF-16 path and `FR_PRIVATE`
    // scopes the registration to this process.
    let installed = unsafe { AddFontResourceExW(wide, FR_PRIVATE, None) };
    if installed > 0 {
        record_gdi_families(r, data);
    } else {
        log::debug!(
            "GDI AddFontResourceExW could not register custom font file, falling back to memory"
        );
        register_gdi_mem(r, data);
    }
}

/// Adds `file` (whose bytes are `data`) to DirectWrite's custom font
/// collection under `key`.
fn register_in_dwrite(
    factory: &IDWriteFactory6,
    r: &mut Registry,
    key: u64,
    file: &IDWriteFontFile,
    data: &[u8],
) -> Result<(), String> {
    let faces = font_set::add_faces(factory, file, data, r.faces.as_ref())
        .map_err(|e| format!("font rejected: {e}"))?;
    let collection = font_set::collection(factory, &faces).map_err(|e| e.to_string())?;
    r.files.push(key);
    r.faces = Some(faces);
    r.collection = Some(collection);
    Ok(())
}

/// Resolves `path` to an absolute Win32 path for DirectWrite and GDI.
///
/// Strips a verbatim local drive prefix (`\\?\X:\…`) when the plain path is
/// shorter than `MAX_PATH` (260 UTF-16 code units) because
/// `AddFontResourceExW` can reject `\\?\` on some Windows configurations,
/// while keeping verbatim paths for long paths and UNC shares.
fn win32_font_path(path: &Path) -> Result<HSTRING, String> {
    use std::os::windows::ffi::OsStrExt as _;
    const MAX_PATH: usize = 260;
    const BACKSLASH: u16 = b'\\' as u16;
    const QUESTION: u16 = b'?' as u16;
    const COLON: u16 = b':' as u16;

    let abs = std::path::absolute(path).map_err(|e| e.to_string())?;
    let units: Vec<u16> = abs.as_os_str().encode_wide().collect();
    let wide = match units.as_slice() {
        [
            BACKSLASH,
            BACKSLASH,
            QUESTION,
            BACKSLASH,
            drive,
            COLON,
            BACKSLASH,
            ..,
        ] if u8::try_from(*drive).is_ok_and(|c| c.is_ascii_alphabetic())
            && units.len() - 4 < MAX_PATH =>
        {
            &units[4..]
        }
        _ => units.as_slice(),
    };
    Ok(HSTRING::from_wide(wide))
}

/// Adds the font in `data` to the registry's collection.
fn add_font(data: &[u8]) -> Result<(), String> {
    let factory: IDWriteFactory6 = crate::gfx::dwrite()
        .cast()
        .map_err(|_| "custom fonts need Windows 10 1803 or later".to_owned())?;
    let key = hash(data);
    #[cfg(test)]
    let _fonts = hold_fonts_exclusive();
    let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let r = &mut registry.0;
    if r.files.contains(&key) {
        return Ok(());
    }
    // SAFETY: COM calls on live objects; without an owner object DirectWrite
    // copies the font data, which only has to live through the call.
    let file = unsafe {
        if r.loader.is_none() {
            let loader = factory
                .CreateInMemoryFontFileLoader()
                .map_err(|e| e.to_string())?;
            factory
                .RegisterFontFileLoader(&loader)
                .map_err(|e| e.to_string())?;
            r.loader = Some(loader);
        }
        let Some(loader) = &r.loader else {
            return Err("no font loader".to_owned());
        };
        let len = u32::try_from(data.len()).map_err(|_| "font data too large".to_owned())?;
        loader
            .CreateInMemoryFontFileReference(&factory, data.as_ptr().cast(), len, None::<&IUnknown>)
            .map_err(|e| e.to_string())?
    };
    register_in_dwrite(&factory, r, key, &file, data)?;
    register_gdi_mem(r, data);
    FONT_GENERATION.fetch_add(1, Ordering::Release);
    Ok(())
}

/// Registers a local TrueType / OpenType font file directly by path so
/// DirectWrite and GDI map it from disk instead of keeping duplicate copies in
/// private memory.
///
/// Returns `Ok(true)` if the font was registered (or was already registered by
/// content hash), `Ok(false)` if the file must go through the in-memory bytes
/// path (WOFF / WOFF2, shorter than a header, or larger than
/// [`nsh_core::image::loader::MAX_BYTES`]), and `Err` if reading or
/// registering the path failed.
fn add_font_file(path: &Path) -> Result<bool, String> {
    use std::io::Read as _;

    let max_bytes = nsh_core::image::loader::MAX_BYTES;
    let mut disk_file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let file_len = disk_file.metadata().map_err(|e| e.to_string())?.len();
    if file_len > max_bytes {
        return Ok(false);
    }
    let mut magic = [0u8; 4];
    match disk_file.read_exact(&mut magic) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
        Err(e) => return Err(e.to_string()),
    }
    if matches!(&magic, b"wOFF" | b"wOF2") {
        return Ok(false);
    }
    // Allocate one extra byte so `read_to_end`'s final EOF probe fits without
    // doubling a large CJK font buffer.
    let cap = usize::try_from(file_len)
        .unwrap_or(0)
        .saturating_add(1)
        .max(magic.len());
    let mut data = Vec::with_capacity(cap);
    data.extend_from_slice(&magic);
    let remaining_limit = max_bytes - magic.len() as u64 + 1;
    disk_file
        .take(remaining_limit)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > max_bytes {
        return Ok(false);
    }

    let font = parse_font(&data)?;
    if font_family_names(&font).next().is_none() {
        return Err("the font has no family name".to_owned());
    }
    let key = hash(&data);
    let wide = win32_font_path(path)?;
    let factory: IDWriteFactory6 = crate::gfx::dwrite()
        .cast()
        .map_err(|_| "custom fonts need Windows 10 1803 or later".to_owned())?;

    #[cfg(test)]
    let _fonts = hold_fonts_exclusive();
    let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let r = &mut registry.0;
    if r.files.contains(&key) {
        return Ok(true);
    }
    // SAFETY: COM call on a live factory with a null-terminated UTF-16 path.
    let file = unsafe {
        factory
            .CreateFontFileReference(&wide, None)
            .map_err(|e| e.to_string())?
    };
    register_in_dwrite(&factory, r, key, &file, &data)?;
    register_gdi_file_or_mem(r, &wide, &data);
    FONT_GENERATION.fetch_add(1, Ordering::Release);
    Ok(true)
}

/// Whether `family` was successfully registered in GDI via
/// `AddFontMemResourceEx` or `AddFontResourceExW`.
fn has_gdi_family(family: &str) -> bool {
    let registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry
        .0
        .gdi_families
        .as_ref()
        .is_some_and(|set| set.contains(&family.to_lowercase()))
}

/// The registered fonts' collection.
fn custom_collection() -> Option<IDWriteFontCollection> {
    let registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    registry.0.collection.as_ref().and_then(|c| c.cast().ok())
}

// --- Fonts ------------------------------------------------------------------------------

/// Raw message font family name reported by `SPI_GETNONCLIENTMETRICS`.
fn system_message_family() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        SystemParametersInfoW,
    };
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure's size is set as the call requires.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some(&mut metrics as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    let face = &metrics.lfMessageFont.lfFaceName;
    let len = face.iter().position(|c| *c == 0).unwrap_or(face.len());
    (ok && len > 0).then(|| String::from_utf16_lossy(&face[..len]))
}

/// Built-in Windows CJK UI message fonts that localize `SPI_GETNONCLIENTMETRICS`
/// away from Segoe UI (often lacking intermediate weights like Semibold 600 and
/// using non-Segoe Latin metrics/glyphs).
fn is_windows_cjk_ui_family(family: &str) -> bool {
    matches!(
        family,
        "Microsoft YaHei UI"
            | "Microsoft YaHei"
            | "Microsoft JhengHei UI"
            | "Microsoft JhengHei"
            | "Yu Gothic UI"
            | "Yu Gothic"
            | "Meiryo UI"
            | "Meiryo"
            | "Malgun Gothic"
            | "SimSun"
            | "NSimSun"
            | "PMingLiU"
            | "MingLiU"
    )
}

/// Selects the primary UI family given the OS message font and a family
/// availability predicate.
///
/// On default Windows locales (including CJK locales whose message font is e.g.
/// `Microsoft YaHei UI`), prefers Windows 11's `Segoe UI Variable Text` and then
/// `Segoe UI` so Latin glyphs, metrics, and intermediate weights (such as
/// Semibold 600) stay consistent; custom user-configured message fonts are
/// preserved verbatim.
fn preferred_ui_family(message: Option<&str>, has_family: impl Fn(&str) -> bool) -> String {
    let use_segoe = match message {
        None => true,
        Some("Segoe UI") => true,
        Some(name) => is_windows_cjk_ui_family(name),
    };
    if use_segoe {
        if has_family("Segoe UI Variable Text") {
            return "Segoe UI Variable Text".to_owned();
        }
        if has_family("Segoe UI") {
            return "Segoe UI".to_owned();
        }
    }
    message.unwrap_or("Segoe UI").to_owned()
}

fn system_has_family(collection: Option<&IDWriteFontCollection>, name: &str) -> bool {
    let Some(collection) = collection else {
        return false;
    };
    let name = HSTRING::from(name);
    let (mut index, mut exists) = (0u32, BOOL(0));
    // SAFETY: COM call on a live system font collection with local out values.
    unsafe {
        collection
            .FindFamilyName(&name, &mut index, &mut exists)
            .is_ok()
            && exists.as_bool()
    }
}

/// The family of the system's UI font (Segoe UI Variable Text / Segoe UI on
/// default Windows locales, or a custom user-configured message font).
pub(crate) fn ui_family() -> Arc<str> {
    let message = system_message_family();
    let mut system = None;
    // SAFETY: COM call on the shared DirectWrite factory with a local out value.
    let _ = unsafe { crate::gfx::dwrite().GetSystemFontCollection(&mut system, false) };
    preferred_ui_family(message.as_deref(), |name| {
        system_has_family(system.as_ref(), name)
    })
    .into()
}

/// The families a `fontFamily` value names, in order: CSS generic and
/// system names map to Windows' fonts, a comma-separated stack stays a
/// list (DirectWrite takes one family: the first installed one is used).
fn family_names(name: &str, ui: &str) -> Vec<String> {
    let mut out = Vec::new();
    use nsh_core::FamilyName;
    nsh_core::for_each_font_family(name, |family| {
        let family = match family {
            FamilyName::Monospace => "Consolas",
            FamilyName::Serif => "Times New Roman",
            FamilyName::Named("cursive") => "Comic Sans MS",
            FamilyName::Named("fantasy") => "Impact",
            FamilyName::Named(f) => f,
            _ => ui,
        };
        out.push(family.to_owned());
    });
    if out.is_empty() {
        out.push(ui.to_owned());
    }
    out
}

/// What apps written for Apple platforms name, as the fonts Windows has.
fn alias(family: &str) -> Option<&'static str> {
    Some(match family {
        "Menlo" | "Monaco" | "SF Mono" | "Courier" => "Consolas",
        "Times" | "New York" => "Times New Roman",
        "Helvetica" | "Helvetica Neue" => "Arial",
        _ => return None,
    })
}

fn font_style(italic: bool) -> DWRITE_FONT_STYLE {
    if italic {
        DWRITE_FONT_STYLE_ITALIC
    } else {
        DWRITE_FONT_STYLE_NORMAL
    }
}

/// Vertical metrics of a font, in ems.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Metrics {
    ascent: f32,
    descent: f32,
    cap: f32,
    x: f32,
}

impl Metrics {
    fn of(m: &DWRITE_FONT_METRICS) -> Metrics {
        let em = f32::from(m.designUnitsPerEm.max(1));
        let or = |v: u16, default: f32| {
            if v > 0 { f32::from(v) / em } else { default }
        };
        Metrics {
            ascent: f32::from(m.ascent) / em,
            descent: f32::from(m.descent) / em,
            cap: or(m.capHeight, CAP_HEIGHT),
            x: or(m.xHeight, X_HEIGHT),
        }
    }
}

/// The font of `collection` named `name` nearest to `weight` and `italic`,
/// if the collection has the family.
fn find_matching_font(
    collection: &IDWriteFontCollection,
    name: &str,
    weight: u16,
    italic: bool,
) -> Option<IDWriteFont> {
    let name = HSTRING::from(name);
    let (mut index, mut exists) = (0u32, BOOL(0));
    // SAFETY: COM calls on a live collection with local out values.
    unsafe {
        collection
            .FindFamilyName(&name, &mut index, &mut exists)
            .ok()?;
        if !exists.as_bool() {
            return None;
        }
        collection
            .GetFontFamily(index)
            .ok()?
            .GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT(i32::from(weight)),
                DWRITE_FONT_STRETCH_NORMAL,
                font_style(italic),
            )
            .ok()
    }
}

fn font_has_char(font: &IDWriteFont, cp: u32) -> bool {
    // SAFETY: COM call on a live font.
    unsafe { font.HasCharacter(cp).is_ok_and(|b| b.as_bool()) }
}

fn is_font_color(font: &IDWriteFont) -> bool {
    // SAFETY: COM calls on a live font.
    unsafe {
        font.CreateFontFace()
            .ok()
            .and_then(|f| f.cast::<IDWriteFontFace2>().ok())
            .is_some_and(|f| f.IsColorFont().as_bool())
    }
}

/// Decodes the UTF-16 scalar starting at `start`, returning `(next_index, cp)`.
fn decode_next_scalar(units: &[u16], start: usize) -> Option<(usize, char)> {
    let ch = char::decode_utf16(units.get(start..)?.iter().copied())
        .next()?
        .ok()?;
    Some((start + ch.len_utf16(), ch))
}

/// True when the cluster starting at UTF-16 offset `start` in `text`
/// explicitly requests text presentation via `U+FE0E` (VS15).
fn cluster_has_vs15(text: &[u16], start: u32) -> bool {
    let Some((next, _)) = decode_next_scalar(text, start as usize) else {
        return false;
    };
    text.get(next) == Some(&VS_TEXT)
}

/// Length in UTF-16 units and presentation of a candidate font cluster.
fn emoji_cluster_utf16(units: &[u16]) -> (usize, bool) {
    use unicode_properties::{
        EmojiStatus, UnicodeEmoji,
        emoji::{is_regional_indicator, is_tag_character},
    };

    fn is_skin_tone(ch: char) -> bool {
        matches!(ch, '\u{1F3FB}'..='\u{1F3FF}')
    }

    fn is_zwj_base(ch: char) -> bool {
        !ch.is_ascii() && !is_regional_indicator(ch) && !is_skin_tone(ch) && ch.is_emoji_char()
    }

    fn emoji_presentation(ch: char) -> bool {
        matches!(
            ch.emoji_status(),
            EmojiStatus::EmojiPresentation
                | EmojiStatus::EmojiPresentationAndModifierBase
                | EmojiStatus::EmojiPresentationAndEmojiComponent
                | EmojiStatus::EmojiPresentationAndModifierAndEmojiComponent
        )
    }

    let Some((mut len, base)) = decode_next_scalar(units, 0) else {
        return (units.len().min(1), false);
    };
    if !base.is_emoji_char() {
        return (len, false);
    }
    let mut emoji = emoji_presentation(base);
    let mut flag = is_regional_indicator(base);
    while let Some((end, ch)) = decode_next_scalar(units, len) {
        match ch {
            '\u{200D}' => {
                // A joiner must not pull adjacent text or a VS15 base into the emoji font.
                let Some((next, right)) = decode_next_scalar(units, end) else {
                    break;
                };
                if !is_zwj_base(base) || !is_zwj_base(right) || units.get(next) == Some(&VS_TEXT) {
                    break;
                }
                emoji = emoji || emoji_presentation(right);
                len = next;
                continue;
            }
            '\u{FE0F}' => emoji = true,
            '\u{FE00}'..='\u{FE0E}' | '\u{E0100}'..='\u{E01EF}' | '\u{20E3}' => {}
            _ if is_skin_tone(ch) => emoji = true,
            _ if is_tag_character(ch) => {}
            _ if flag && is_regional_indicator(ch) => flag = false,
            _ => break,
        }
        len = end;
    }
    (len, emoji && !units[..len].contains(&VS_TEXT))
}

/// Visit whole clusters in layout coordinates, skipping ordinary text without
/// any font lookups or allocations.
fn next_presentation(units: &[u16], mut start: usize) -> Option<std::ops::Range<usize>> {
    if start == 0 && units.len() >= 32 {
        // Evaluate all lanes so the compiler can vectorize ordinary text.
        for block in units.as_chunks::<32>().0 {
            if block.iter().fold(false, |found, &u| {
                found
                    | (0x2300..=0x2BFF).contains(&u)
                    | (0xD800..=0xDBFF).contains(&u)
                    | (u == ZWJ)
                    | (u == VS_TEXT)
                    | (u == VS_EMOJI)
            }) {
                break;
            }
            start += block.len();
        }
        if start == units.len() {
            return None;
        }
        // A selector or joiner at the boundary may belong to the previous base.
        start = start.saturating_sub(1);
    }

    while start < units.len() {
        // BMP default emoji lie in these symbol blocks. Check selectors and ZWJ
        // separately so ordinary text skips decoding and Unicode property lookups.
        if !matches!(units[start], 0x2300..=0x2BFF | 0xD800..=0xDBFF)
            && !matches!(
                units.get(start + 1).copied(),
                Some(VS_TEXT | VS_EMOJI | ZWJ)
            )
        {
            start += 1;
            continue;
        }
        let Some((end, base)) = decode_next_scalar(units, start) else {
            start += 1;
            continue;
        };
        if units.get(end) == Some(&VS_TEXT) {
            let keycap = matches!(base, '0'..='9' | '#' | '*')
                && units.get(end + 1) == Some(&COMBINING_KEYCAP);
            return Some(start..end + 1 + usize::from(keycap));
        }
        let (len, emoji) = emoji_cluster_utf16(&units[start..]);
        if emoji {
            return Some(start..start + len);
        }
        start += len;
    }
    None
}

/// Minimal `IDWriteTextAnalysisSource` holding one UTF-16 scalar to probe
/// DirectWrite's system font fallback via `MapCharacters`.
#[implement(IDWriteTextAnalysisSource)]
struct FallbackProbe {
    units: [u16; 2],
    len: u32,
}

impl IDWriteTextAnalysisSource_Impl for FallbackProbe_Impl {
    fn GetTextAtPosition(
        &self,
        pos: u32,
        text: *mut *mut u16,
        len: *mut u32,
    ) -> windows::core::Result<()> {
        // SAFETY: DirectWrite passes valid out pointers; `self.units` outlives
        // the `MapCharacters` call.
        unsafe {
            if pos >= self.len {
                *text = std::ptr::null_mut();
                *len = 0;
            } else {
                *text = self.units.as_ptr().add(pos as usize).cast_mut();
                *len = self.len - pos;
            }
        }
        Ok(())
    }

    fn GetTextBeforePosition(
        &self,
        pos: u32,
        text: *mut *mut u16,
        len: *mut u32,
    ) -> windows::core::Result<()> {
        // SAFETY: DirectWrite passes valid out pointers.
        unsafe {
            if pos == 0 || pos > self.len {
                *text = std::ptr::null_mut();
                *len = 0;
            } else {
                *text = self.units.as_ptr().cast_mut();
                *len = pos;
            }
        }
        Ok(())
    }

    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
    }

    fn GetLocaleName(
        &self,
        pos: u32,
        len: *mut u32,
        locale: *mut *mut u16,
    ) -> windows::core::Result<()> {
        static EMPTY: u16 = 0;
        // SAFETY: DirectWrite passes valid out pointers.
        unsafe {
            *len = self.len.saturating_sub(pos);
            *locale = (&raw const EMPTY).cast_mut();
        }
        Ok(())
    }

    fn GetNumberSubstitution(
        &self,
        pos: u32,
        len: *mut u32,
        sub: windows_core::OutRef<IDWriteNumberSubstitution>,
    ) -> windows::core::Result<()> {
        // SAFETY: DirectWrite passes a valid out pointer.
        unsafe {
            *len = self.len.saturating_sub(pos);
        }
        let _ = sub.write(None);
        Ok(())
    }
}

/// System fonts for emoji presentation and explicit text variation selectors.
struct PresentationFonts {
    system: IDWriteFontCollection,
    system_fallback: Option<IDWriteFontFallback>,
    /// `"Segoe UI Symbol"` (non-color), if installed.
    symbol_family: HSTRING,
    symbol_font: Option<IDWriteFont>,
    /// `"Segoe UI Emoji"` (color), if installed.
    emoji_family: HSTRING,
    emoji_has_keycap: bool,
    /// Per-codepoint cache of whether DirectWrite's system font fallback
    /// resolves `cp` to a color font.
    fallback_color_cache: FxHashMap<u32, bool>,
}

impl PresentationFonts {
    fn new(factory: &IDWriteFactory2) -> Option<Self> {
        let mut system = None;
        // SAFETY: COM call with a local out value.
        let _ = unsafe { factory.GetSystemFontCollection(&mut system, false) };
        let system = system?;
        // SAFETY: COM call on live factory.
        let system_fallback = unsafe { factory.GetSystemFontFallback().ok() };
        let symbol_font = find_matching_font(&system, "Segoe UI Symbol", 400, false)
            .filter(|f| !is_font_color(f));
        let emoji_font =
            find_matching_font(&system, "Segoe UI Emoji", 400, false).filter(is_font_color);
        Some(Self {
            system,
            system_fallback,
            symbol_family: HSTRING::from("Segoe UI Symbol"),
            symbol_font,
            emoji_family: HSTRING::from("Segoe UI Emoji"),
            emoji_has_keycap: emoji_font
                .as_ref()
                .is_some_and(|f| font_has_char(f, u32::from(COMBINING_KEYCAP))),
            fallback_color_cache: FxHashMap::default(),
        })
    }

    fn select_symbol(
        &mut self,
        cp: u32,
        keycap: bool,
        mut has_text: impl FnMut(u32) -> bool,
    ) -> Option<(HSTRING, bool)> {
        let mark = u32::from(COMBINING_KEYCAP);
        if has_text(cp) && (!keycap || has_text(mark)) {
            return None;
        }
        let color = (keycap && self.emoji_has_keycap) || self.system_fallback_is_color(cp);
        let symbol = self.symbol_font.as_ref()?;
        (color && font_has_char(symbol, cp) && (!keycap || font_has_char(symbol, mark)))
            .then(|| (self.symbol_family.clone(), false))
    }

    fn system_fallback_is_color(&mut self, cp: u32) -> bool {
        if let Some(&cached) = self.fallback_color_cache.get(&cp) {
            return cached;
        }
        let is_color = self.system_fallback.as_ref().is_some_and(|fallback| {
            let Some(ch) = char::from_u32(cp) else {
                return false;
            };
            let mut units = [0u16; 2];
            let len = ch.encode_utf16(&mut units).len() as u32;
            let source: IDWriteTextAnalysisSource = FallbackProbe { units, len }.into();
            let mut mapped_len = 0u32;
            let mut mapped_font: Option<IDWriteFont> = None;
            let mut scale = 1.0f32;
            // SAFETY: COM call on live objects with local out values.
            let ok = unsafe {
                fallback
                    .MapCharacters(
                        &source,
                        0,
                        len,
                        Some(&self.system),
                        PCWSTR::null(),
                        DWRITE_FONT_WEIGHT(400),
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        &mut mapped_len,
                        &mut mapped_font,
                        &mut scale,
                    )
                    .is_ok()
            };
            ok && mapped_font.as_ref().is_some_and(is_font_color)
        });
        if self.fallback_color_cache.len() >= 512 {
            self.fallback_color_cache.clear();
        }
        self.fallback_color_cache.insert(cp, is_color);
        is_color
    }
}

thread_local! {
    static PRESENTATION_FONTS: RefCell<Option<Option<PresentationFonts>>> = const { RefCell::new(None) };
}

/// Drops the system fonts this UI thread keeps for emoji presentation. They
/// belong to DirectWrite, not to the graphics device, so losing the device
/// keeps them.
pub(crate) fn clear_presentation_fonts() {
    let _ = PRESENTATION_FONTS.try_with(|fonts| fonts.borrow_mut().take());
}

#[cfg(test)]
pub(crate) fn presentation_fonts_cached() -> bool {
    PRESENTATION_FONTS.with_borrow(Option::is_some)
}

#[derive(Debug)]
struct PresentationFamily {
    name: HSTRING,
    custom: bool,
    font: IDWriteFont,
    color: bool,
}

#[derive(Debug)]
struct PresentationStack(Vec<PresentationFamily>);

impl PresentationStack {
    fn new(
        system: &IDWriteFontCollection,
        custom: Option<&IDWriteFontCollection>,
        ui: &str,
        family: Option<&str>,
        weight: u16,
        italic: bool,
    ) -> Self {
        let names = match family {
            Some(f) => family_names(f, ui),
            None => vec![ui.to_owned()],
        };
        let find = |name: &str| {
            if let Some(font) = custom.and_then(|c| find_matching_font(c, name, weight, italic)) {
                return Some((true, font));
            }
            Some((false, find_matching_font(system, name, weight, italic)?))
        };
        let families = names
            .iter()
            .filter_map(|name| {
                let (custom, font) = find(name).or_else(|| alias(name).and_then(find))?;
                Some(PresentationFamily {
                    name: HSTRING::from(name),
                    custom,
                    color: is_font_color(&font),
                    font,
                })
            })
            .collect();
        Self(families)
    }

    fn select(&self, fonts: &mut PresentationFonts, cluster: &[u16]) -> Option<(HSTRING, bool)> {
        let (end, base) = decode_next_scalar(cluster, 0)?;
        let cp = u32::from(base);
        if cluster.get(end) == Some(&VS_TEXT) {
            let keycap = cluster.last() == Some(&COMBINING_KEYCAP);
            return fonts.select_symbol(cp, keycap, |cp| {
                self.0
                    .iter()
                    .find(|family| font_has_char(&family.font, cp))
                    .is_some_and(|family| !family.color)
            });
        }
        let family = self
            .0
            .iter()
            .find(|family| family.color && font_has_char(&family.font, cp));
        Some(match family {
            Some(family) => (family.name.clone(), family.custom),
            None => (fonts.emoji_family.clone(), false),
        })
    }
}

/// Choose one font for a whole cluster, batching adjacent ranges with the same family.
/// Callers locate the first candidate before resolving fonts.
fn apply_variation_selectors(
    layout: &IDWriteTextLayout,
    units: &[u16],
    first: std::ops::Range<usize>,
    custom: Option<&IDWriteFontCollection>,
    mut select: impl FnMut(u32, &[u16], &mut PresentationFonts) -> Option<(HSTRING, bool)>,
) {
    PRESENTATION_FONTS.with_borrow_mut(|slot| {
        let Some(fonts) = slot.get_or_insert_with(|| PresentationFonts::new(&crate::gfx::dwrite()))
        else {
            return;
        };
        let set_family = |fonts: &PresentationFonts,
                          run: std::ops::Range<usize>,
                          (name, registered): (HSTRING, bool)| {
            let r = range(run.start as u32, run.end as u32);
            // SAFETY: the layout and collections are live, and the range is inside the layout.
            unsafe {
                if let Some(custom) = custom {
                    let collection = if registered { custom } else { &fonts.system };
                    let _ = layout.SetFontCollection(Some(collection), r);
                }
                let _ = layout.SetFontFamilyName(&name, r);
            }
        };
        let mut pending = 0..0;
        let mut selected = None;
        for run in std::iter::successors(Some(first), |r| next_presentation(units, r.end)) {
            let Some(family) = select(run.start as u32, &units[run.clone()], fonts) else {
                continue;
            };
            if pending.end == run.start && selected.as_ref() == Some(&family) {
                pending.end = run.end;
                continue;
            }
            if let Some(previous) = selected.replace(family) {
                set_family(fonts, pending, previous);
            }
            pending = run;
        }
        if let Some(family) = selected {
            set_family(fonts, pending, family);
        }
    });
}

/// Applies default emoji presentation and variation selectors to a single-style
/// DirectWrite layout (input placeholders, alert labels).
pub(crate) fn apply_variation_selectors_for_family(
    layout: &IDWriteTextLayout,
    units: &[u16],
    family: Option<&str>,
    weight: u16,
    italic: bool,
) {
    apply_single_style(layout, units, family, weight, italic, &OnceCell::new());
}

fn apply_single_style(
    layout: &IDWriteTextLayout,
    units: &[u16],
    family: Option<&str>,
    weight: u16,
    italic: bool,
    presentation: &OnceCell<PresentationStack>,
) {
    let Some(first) = next_presentation(units, 0) else {
        return;
    };
    thread_local! {
        static UI: Arc<str> = ui_family();
    }
    let custom = custom_collection();
    apply_variation_selectors(
        layout,
        units,
        first,
        custom.as_ref(),
        |_, cluster, fonts| {
            let stack = presentation.get_or_init(|| {
                let ui = UI.with(Arc::clone);
                PresentationStack::new(&fonts.system, custom.as_ref(), &ui, family, weight, italic)
            });
            stack.select(fonts, cluster)
        },
    );
}

/// The metrics of the font of `collection` named `name` nearest to
/// `weight` and `italic`, if the collection has the family.
fn find_font(
    collection: &IDWriteFontCollection,
    name: &str,
    weight: u16,
    italic: bool,
) -> Option<Metrics> {
    let font = find_matching_font(collection, name, weight, italic)?;
    let mut m = DWRITE_FONT_METRICS::default();
    // SAFETY: COM call on a live font with a local out value.
    unsafe { font.GetMetrics(&mut m) };
    Some(Metrics::of(&m))
}

/// The Win32/GDI family name (Name ID 1) of `font`, if present: GDI
/// (`AddFontMemResourceEx`) indexes non-RIBBI weights under this name rather
/// than the DirectWrite typographic family name (Name ID 16).
fn win32_family_name(font: &IDWriteFont) -> Option<String> {
    let mut strings = None;
    let mut exists = BOOL(0);
    // SAFETY: COM calls on live objects with local out values and sized buffers.
    unsafe {
        font.GetInformationalStrings(
            DWRITE_INFORMATIONAL_STRING_WIN32_FAMILY_NAMES,
            &mut strings,
            &mut exists,
        )
        .ok()?;
        if !exists.as_bool() {
            return None;
        }
        let strings = strings?;
        if strings.GetCount() == 0 {
            return None;
        }
        let mut index = 0u32;
        let mut found = BOOL(0);
        if strings
            .FindLocaleName(&HSTRING::from("en-us"), &mut index, &mut found)
            .is_err()
            || !found.as_bool()
        {
            index = 0;
        }
        let len = strings.GetStringLength(index).ok()? as usize;
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len + 1];
        strings.GetString(index, &mut buf).ok()?;
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// A `fontFamily` list resolved for a text input or canvas.
pub(crate) struct ResolvedFamily {
    /// The primary family name for DirectWrite `CreateTextFormat`.
    pub(crate) name: HSTRING,
    /// The face name for RichEdit `CHARFORMAT2W.szFaceName`.
    pub(crate) gdi_name: String,
    /// True when `gdi_name` is an app-registered font loaded via GDI
    /// (`AddFontMemResourceEx` or `AddFontResourceExW`; RichEdit must render in
    /// GDI mode because `TXTBIT_D2DDWRITE` only sees DirectWrite's system font
    /// collection).
    pub(crate) gdi_custom: bool,
    /// The custom font collection when the primary family is app-registered.
    pub(crate) collection: Option<IDWriteFontCollection>,
    /// Any remaining installed/registered families in the stack as DirectWrite
    /// fallback (`None`: the system's alone).
    pub(crate) fallback: Option<IDWriteFontFallback>,
    presentation: OnceCell<PresentationStack>,
}

impl ResolvedFamily {
    pub(crate) fn apply_canvas_presentation(
        &self,
        layout: &IDWriteTextLayout,
        units: &[u16],
        font: &nsh_core::canvas::CanvasFont,
    ) {
        apply_single_style(
            layout,
            units,
            font.family.as_deref(),
            font.weight,
            font.italic,
            &self.presentation,
        );
    }
}

/// Builds a DirectWrite fallback chain over `families`, optionally followed
/// by the system's fallback (`None` when `families` is empty).
fn build_fallback_chain(
    factory: &IDWriteFactory2,
    families: &[(HSTRING, bool)],
    custom: Option<&IDWriteFontCollection>,
    include_system: bool,
) -> Option<IDWriteFontFallback> {
    if families.is_empty() {
        return None;
    }
    let everything = [DWRITE_UNICODE_RANGE {
        first: 0,
        last: 0x10_FFFF,
    }];
    // SAFETY: COM calls on live objects; the names outlive the calls.
    unsafe {
        let builder = factory.CreateFontFallbackBuilder().ok()?;
        for (name, registered) in families {
            let names = [name.as_ptr()];
            let collection = if *registered { custom } else { None };
            builder
                .AddMapping(
                    &everything,
                    &names,
                    collection,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    1.0,
                )
                .ok()?;
        }
        if include_system && let Ok(system) = factory.GetSystemFontFallback() {
            let _ = builder.AddMappings(&system);
        }
        builder.CreateFontFallback().ok()
    }
}

/// Builds a DirectWrite fallback chain over `families` followed by the
/// system's fallback (`None` when `families` is empty).
fn build_fallback(
    factory: &IDWriteFactory2,
    families: &[(HSTRING, bool)],
    custom: Option<&IDWriteFontCollection>,
) -> Option<IDWriteFontFallback> {
    build_fallback_chain(factory, families, custom, true)
}

/// Resolves a `fontFamily` stack (with CSS generics, Apple-platform aliases,
/// app-registered custom fonts, and system fonts) using the same rules as
/// [`DWriteTextEngine`].
pub(crate) fn resolve_family(family: Option<&str>, weight: u16, italic: bool) -> ResolvedFamily {
    thread_local! {
        static UI: Arc<str> = ui_family();
    }
    let ui = UI.with(Arc::clone);
    let factory = crate::gfx::dwrite();
    let custom = custom_collection();
    let mut system = None;
    // SAFETY: a COM call with a local out value.
    let _ = unsafe { factory.GetSystemFontCollection(&mut system, false) };
    let names = match family {
        Some(name) => family_names(name, &ui),
        None => vec![ui.to_string()],
    };
    let find = |name: &str| -> Option<(String, String, bool)> {
        if let Some(c) = &custom
            && let Some(font) = find_matching_font(c, name, weight, italic)
        {
            let gdi = win32_family_name(&font).unwrap_or_else(|| name.to_owned());
            return Some((name.to_owned(), gdi, true));
        }
        find_matching_font(system.as_ref()?, name, weight, italic)?;
        Some((name.to_owned(), name.to_owned(), false))
    };
    let (primary, mut gdi_name, is_custom) = names
        .iter()
        .find_map(|n| find(n))
        .or_else(|| names.iter().find_map(|n| alias(n).and_then(find)))
        .unwrap_or_else(|| (ui.to_string(), ui.to_string(), false));
    let mut gdi_custom = is_custom && (has_gdi_family(&gdi_name) || has_gdi_family(&primary));
    // If DirectWrite accepted the custom font but GDI rejected it, keep the
    // custom font for DirectWrite (`CreateTextFormat`) while giving RichEdit
    // the next installed system family in the stack (or the UI font).
    if is_custom && !gdi_custom {
        let find_system = |name: &str| -> Option<String> {
            find_matching_font(system.as_ref()?, name, weight, italic)?;
            Some(name.to_owned())
        };
        gdi_name = names
            .iter()
            .find_map(|n| find_system(n))
            .or_else(|| names.iter().find_map(|n| alias(n).and_then(find_system)))
            .unwrap_or_else(|| ui.to_string());
        gdi_custom = false;
    }
    let primary_h = HSTRING::from(&primary);
    let mut others: Vec<(HSTRING, bool)> = Vec::new();
    for (found, _, registered) in names
        .iter()
        .filter_map(|n| find(n).or_else(|| alias(n).and_then(find)))
    {
        let h = HSTRING::from(&found);
        if h != primary_h && !others.iter().any(|(n, _)| *n == h) {
            others.push((h, registered));
        }
    }
    let fallback = build_fallback(&factory, &others, custom.as_ref());
    ResolvedFamily {
        name: primary_h,
        gdi_name,
        gdi_custom,
        collection: if is_custom { custom } else { None },
        fallback,
        presentation: OnceCell::new(),
    }
}

/// Reads the English name (or the first available) from `strings`.
fn localized_name(strings: &IDWriteLocalizedStrings) -> Option<String> {
    // SAFETY: COM calls on live objects with local out values and sized buffers.
    unsafe {
        if strings.GetCount() == 0 {
            return None;
        }
        let mut index = 0u32;
        let mut found = BOOL(0);
        if strings
            .FindLocaleName(&HSTRING::from("en-us"), &mut index, &mut found)
            .is_err()
            || !found.as_bool()
        {
            index = 0;
        }
        let len = strings.GetStringLength(index).ok()? as usize;
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len + 1];
        strings.GetString(index, &mut buf).ok()?;
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// The DirectWrite family name of `font` (English when it has one): the
/// name `fontFamily` and RichEdit's DirectWrite mode use, the same for every
/// weight of the family.
fn dwrite_family_name(font: &IDWriteFont) -> Option<String> {
    // SAFETY: COM calls on live objects.
    let strings = unsafe { font.GetFontFamily().ok()?.GetFamilyNames().ok()? };
    localized_name(&strings)
}

/// Text for DirectWrite's font fallback ([`fallback_faces`] and per-span
/// fallback mapping): one paragraph direction and locale.
#[implement(IDWriteTextAnalysisSource)]
struct FallbackSource {
    text: Vec<u16>,
    /// NUL-terminated.
    locale: Vec<u16>,
    reading_direction: DWRITE_READING_DIRECTION,
}

impl IDWriteTextAnalysisSource_Impl for FallbackSource_Impl {
    fn GetTextAtPosition(
        &self,
        position: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> windows::core::Result<()> {
        let len = self.text.len() as u32;
        // SAFETY: DirectWrite passes valid out pointers; the text outlives
        // the analysis.
        unsafe {
            if position >= len {
                *text = std::ptr::null_mut();
                *length = 0;
            } else {
                *text = self.text.as_ptr().add(position as usize).cast_mut();
                *length = len - position;
            }
        }
        Ok(())
    }

    fn GetTextBeforePosition(
        &self,
        position: u32,
        text: *mut *mut u16,
        length: *mut u32,
    ) -> windows::core::Result<()> {
        let len = self.text.len() as u32;
        // SAFETY: as above.
        unsafe {
            if position == 0 || position > len {
                *text = std::ptr::null_mut();
                *length = 0;
            } else {
                *text = self.text.as_ptr().cast_mut();
                *length = position;
            }
        }
        Ok(())
    }

    fn GetParagraphReadingDirection(&self) -> DWRITE_READING_DIRECTION {
        self.reading_direction
    }

    fn GetLocaleName(
        &self,
        position: u32,
        length: *mut u32,
        locale: *mut *mut u16,
    ) -> windows::core::Result<()> {
        // SAFETY: as above.
        unsafe {
            *length = (self.text.len() as u32).saturating_sub(position);
            *locale = self.locale.as_ptr().cast_mut();
        }
        Ok(())
    }

    fn GetNumberSubstitution(
        &self,
        position: u32,
        length: *mut u32,
        _substitution: windows::core::OutRef<IDWriteNumberSubstitution>,
    ) -> windows::core::Result<()> {
        // SAFETY: as above; no substitution (the out value stays null).
        unsafe { *length = (self.text.len() as u32).saturating_sub(position) };
        Ok(())
    }
}

/// The runs of `text` (UTF-16) the first installed family of `family`
/// lacks, each with the family name of the font DirectWrite falls back
/// to for it, the way Text draws them: the rest of the stack, then the
/// system's fallback for `locale` (empty: the user's). `(start, length,
/// face)`, adjacent runs of one face merged.
///
/// RichEdit (`<Input>`) takes a single face and binds Han characters to it
/// whenever it covers a CJK character set, so a Japanese face showed boxes
/// for Simplified Chinese characters it has no glyph for (#6452).
pub(crate) fn fallback_faces(
    text: &[u16],
    family: &ResolvedFamily,
    weight: u16,
    italic: bool,
    locale: &str,
) -> Vec<(u32, u32, String)> {
    let mut out: Vec<(u32, u32, String)> = Vec::new();
    // Nothing to fall back for in ASCII (the common case: no COM calls).
    if text.iter().all(|&u| u < 0x80) {
        return out;
    }
    let factory = crate::gfx::dwrite();
    // SAFETY: COM calls on live objects with local out values; the source
    // holds its text for the calls.
    unsafe {
        let fallback = match &family.fallback {
            Some(f) => f.clone(),
            None => match factory.GetSystemFontFallback() {
                Ok(f) => f,
                Err(_) => return out,
            },
        };
        // `MapCharacters` looks the base family up only in the collection
        // it is given: unlike a text format's, a missing collection is not
        // the system's, and every character then went to the fallback
        // (ASCII included), so a field's own face lost the text it covers.
        let collection = match &family.collection {
            Some(c) => Some(c.clone()),
            None => {
                let mut system = None;
                let _ = factory.GetSystemFontCollection(&mut system, false);
                system
            }
        };
        let mut locale_w: Vec<u16> = locale.encode_utf16().collect();
        locale_w.push(0);
        let source: IDWriteTextAnalysisSource = FallbackSource {
            text: text.to_vec(),
            locale: locale_w,
            reading_direction: DWRITE_READING_DIRECTION_LEFT_TO_RIGHT,
        }
        .into();
        let len = text.len() as u32;
        let primary = family.name.to_string_lossy().to_lowercase();
        let gdi = family.gdi_name.to_lowercase();
        let mut pos = 0u32;
        while pos < len {
            let mut mapped = 0u32;
            let mut font: Option<IDWriteFont> = None;
            let mut scale = 1.0f32;
            if fallback
                .MapCharacters(
                    &source,
                    pos,
                    len - pos,
                    collection.as_ref(),
                    &family.name,
                    DWRITE_FONT_WEIGHT(i32::from(weight)),
                    font_style(italic),
                    DWRITE_FONT_STRETCH_NORMAL,
                    &mut mapped,
                    &mut font,
                    &mut scale,
                )
                .is_err()
                || mapped == 0
            {
                break;
            }
            if let Some(font) = font
                && let Some(name) = dwrite_family_name(&font)
            {
                let lower = name.to_lowercase();
                if lower != primary && lower != gdi {
                    // GDI has its own names for registered fonts.
                    let name = if has_gdi_family(&name) {
                        win32_family_name(&font).unwrap_or(name)
                    } else {
                        name
                    };
                    match out.last_mut() {
                        Some((start, n, face)) if *start + *n == pos && *face == name => {
                            *n += mapped;
                        }
                        _ => out.push((pos, mapped, name)),
                    }
                }
            }
            pos += mapped;
        }
    }
    out
}

/// A `fontFamily` resolved to an installed (or registered) family.
#[derive(Debug)]
struct Face {
    /// The family name DirectWrite gets.
    name: HSTRING,
    /// It is a registered font (in [`custom_collection`]).
    custom: bool,
    /// Its primary font's metrics.
    metrics: Metrics,
    /// The other installed/registered families of its `fontFamily` list, in order.
    fallback_families: Box<[(HSTRING, bool)]>,
    /// The other families of its `fontFamily` list the system has, which
    /// characters the first lacks are taken from before the system's
    /// fallback (`None`: the system's alone).
    fallback: Option<IDWriteFontFallback>,
    /// The other families alone (without the system fallback), built lazily
    /// when a paragraph applies fallback chains per span.
    span_fallback: OnceCell<Option<IDWriteFontFallback>>,
    /// Resolve color and coverage only for faces used by presentation clusters.
    presentation: OnceCell<PresentationStack>,
}

/// Metrics of a font a run is set in.
#[derive(Debug)]
struct FontInfo {
    face: Shared<IDWriteFontFace>,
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
    /// It has color glyphs (emoji).
    color: bool,
}

impl std::fmt::Debug for Shared<IDWriteFontFace> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IDWriteFontFace")
    }
}

// --- The final layout ---------------------------------------------------------------------

/// A layer of a color glyph run (an emoji's colored parts).
struct Layer {
    face: Shared<IDWriteFontFace>,
    size: f32,
    glyphs: Box<[u16]>,
    advances: Box<[f32]>,
    offsets: Box<[DWRITE_GLYPH_OFFSET]>,
    /// Origin relative to its run's.
    dx: f32,
    dy: f32,
    /// Its color; `None` is the text's.
    color: Option<Color>,
}

/// A glyph run in one font, at its pen position in the content box.
struct Run {
    font: Arc<FontInfo>,
    /// Pen x of the first glyph: the left end of a left-to-right run, the
    /// right end of a right-to-left one (glyphs are in text order).
    x: f32,
    /// Baseline (points).
    baseline: f32,
    /// Bidi level (odd: right to left).
    bidi: u32,
    glyphs: Box<[u16]>,
    advances: Box<[f32]>,
    offsets: Box<[DWRITE_GLYPH_OFFSET]>,
    /// UTF-16 offset of each glyph's cluster.
    indices: Box<[u32]>,
    /// The color layers when the run has color glyphs.
    layers: Option<Box<[Layer]>>,
    /// Whether it is the ellipsis DirectWrite trimmed the text with: drawn,
    /// but not text a selection covers.
    sign: bool,
}

impl Run {
    fn rtl(&self) -> bool {
        self.bidi % 2 == 1
    }

    fn width(&self) -> f32 {
        self.advances.iter().sum()
    }

    /// The left edge and width of its glyphs, in text order.
    fn boxes(&self) -> impl Iterator<Item = (f32, f32, u32)> + '_ {
        let rtl = self.rtl();
        let mut pen = 0.0;
        self.advances
            .iter()
            .zip(self.indices.iter())
            .map(move |(&w, &index)| {
                let x = if rtl { self.x - pen - w } else { self.x + pen };
                pen += w;
                (x, w, index)
            })
    }

    /// Its left edge.
    fn left(&self) -> f32 {
        if self.rtl() {
            self.x - self.width()
        } else {
            self.x
        }
    }
}

/// One line of a final layout.
#[derive(Clone)]
struct Line {
    info: TextLine,
    /// Its runs in [`WinLayout::runs`].
    runs: std::ops::Range<usize>,
    /// Inclusive-exclusive UTF-16 offset span across all non-sign stops on
    /// this line (`min_index..max_index + 1`), or `0..0` when none exist.
    stop_range: std::ops::Range<u32>,
    /// Conservative vertical ink extent `(top, bottom)` in content
    /// coordinates across the line box and every run's font extents/offsets.
    ink_y: (f32, f32),
    /// Largest font em size on the line (points), used as a conservative
    /// overhang pad when culling off-clip lines.
    max_em: f32,
}

/// An attachment as placed in a final layout.
#[derive(Clone, Copy)]
struct Inline {
    /// Its placeholder (UTF-16 offset).
    index: u32,
    /// Left edge (content coordinates).
    x: f32,
    width: f32,
}

/// A box on a line a caret sits next to: a glyph, or an attachment.
struct Stop {
    /// Left edge (content coordinates).
    x: f32,
    width: f32,
    /// UTF-16 offset of the cluster (or the placeholder) it shows.
    index: u32,
    /// Whether it is right to left: its cluster starts at its right edge.
    rtl: bool,
    /// Whether it is a glyph of the trimming ellipsis.
    sign: bool,
}

/// A final layout: plain data, drawn on the main thread.
#[derive(Default)]
pub(crate) struct WinLayout {
    runs: Vec<Arc<Run>>,
    lines: Vec<Line>,
    attachments: Vec<Option<(f32, f32)>>,
    /// The attachments placed, to hit test lines that hold them (the text
    /// is not at hand there).
    inline: Vec<Inline>,
}

// --- Recording ------------------------------------------------------------------------------

/// A glyph run as DirectWrite drew it.
struct RawRun {
    face: IDWriteFontFace,
    size: f32,
    x: f32,
    y: f32,
    bidi: u32,
    glyphs: Vec<u16>,
    advances: Vec<f32>,
    offsets: Vec<DWRITE_GLYPH_OFFSET>,
    indices: Vec<u32>,
    /// The glyphs of an ellipsis DirectWrite trimmed text with.
    sign: bool,
}

#[derive(Default)]
struct Recording {
    runs: Vec<RawRun>,
    /// Placeholders drawn: their number, top left.
    objects: Vec<(usize, f32, f32)>,
    /// The offset after the last glyph seen (where an ellipsis goes).
    next: u32,
}

/// A text renderer that records what a layout draws.
#[implement(IDWriteTextRenderer)]
struct Recorder {
    /// The attachments' inline objects (their pointers), in order.
    placeholders: Vec<usize>,
    /// The leading margins' inline objects (their pointers): they draw
    /// nothing and are no attachment.
    indents: Vec<usize>,
    out: RefCell<Recording>,
    /// While an ellipsis sign draws: the offset its glyphs stand for.
    sign: Cell<Option<u32>>,
}

impl IDWritePixelSnapping_Impl for Recorder_Impl {
    fn IsPixelSnappingDisabled(&self, _context: *const c_void) -> windows::core::Result<BOOL> {
        // Positions independent of the pixel grid: the main thread draws
        // at any scale and transform.
        Ok(true.into())
    }

    fn GetCurrentTransform(
        &self,
        _context: *const c_void,
        transform: *mut DWRITE_MATRIX,
    ) -> windows::core::Result<()> {
        // SAFETY: DirectWrite passes a valid out pointer.
        unsafe {
            *transform = DWRITE_MATRIX {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: 1.0,
                dx: 0.0,
                dy: 0.0,
            };
        }
        Ok(())
    }

    fn GetPixelsPerDip(&self, _context: *const c_void) -> windows::core::Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for Recorder_Impl {
    fn DrawGlyphRun(
        &self,
        _context: *const c_void,
        x: f32,
        y: f32,
        _mode: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        description: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        // SAFETY: DirectWrite passes a valid run (and description, when not
        // null) whose arrays hold `glyphCount` glyphs and `stringLength`
        // cluster entries, alive for the call.
        unsafe {
            let Some(run) = run.as_ref() else {
                return Ok(());
            };
            let Some(face) = (*run.fontFace).clone() else {
                return Ok(());
            };
            let n = run.glyphCount as usize;
            if n == 0 {
                return Ok(());
            }
            let glyphs = std::slice::from_raw_parts(run.glyphIndices, n).to_vec();
            let advances = if run.glyphAdvances.is_null() {
                vec![0.0; n]
            } else {
                std::slice::from_raw_parts(run.glyphAdvances, n).to_vec()
            };
            let offsets = if run.glyphOffsets.is_null() {
                vec![DWRITE_GLYPH_OFFSET::default(); n]
            } else {
                std::slice::from_raw_parts(run.glyphOffsets, n).to_vec()
            };
            let mut indices = vec![u32::MAX; n];
            let mut out = self.out.borrow_mut();
            match (self.sign.get(), description.as_ref()) {
                (Some(at), _) => indices.fill(at),
                (None, Some(d)) if !d.clusterMap.is_null() => {
                    let clusters =
                        std::slice::from_raw_parts(d.clusterMap, d.stringLength as usize);
                    // The first character of each cluster names its glyphs.
                    for (i, &g) in clusters.iter().enumerate().rev() {
                        if let Some(slot) = indices.get_mut(g as usize) {
                            *slot = d.textPosition + i as u32;
                        }
                    }
                    let mut last = d.textPosition;
                    for slot in &mut indices {
                        if *slot == u32::MAX {
                            *slot = last;
                        }
                        last = *slot;
                    }
                    out.next = out.next.max(d.textPosition + d.stringLength);
                }
                _ => indices.fill(out.next),
            }
            out.runs.push(RawRun {
                face,
                size: run.fontEmSize,
                x,
                y,
                bidi: run.bidiLevel,
                glyphs,
                advances,
                offsets,
                indices,
                sign: self.sign.get().is_some(),
            });
        }
        Ok(())
    }

    fn DrawUnderline(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _underline: *const DWRITE_UNDERLINE,
        _effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        // Decorations are drawn from the spans, never set on layouts.
        Ok(())
    }

    fn DrawStrikethrough(
        &self,
        _context: *const c_void,
        _x: f32,
        _y: f32,
        _strikethrough: *const DWRITE_STRIKETHROUGH,
        _effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn DrawInlineObject(
        &self,
        context: *const c_void,
        x: f32,
        y: f32,
        object: Ref<IDWriteInlineObject>,
        sideways: BOOL,
        rtl: BOOL,
        effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        let object = object.ok()?;
        let ptr = object.as_raw() as usize;
        if self.indents.contains(&ptr) {
            return Ok(());
        }
        if let Some(n) = self.placeholders.iter().position(|p| *p == ptr) {
            self.out.borrow_mut().objects.push((n, x, y));
            return Ok(());
        }
        // The ellipsis of trimmed text: it draws its glyphs through us.
        let at = self.out.borrow().next;
        self.sign.set(Some(at));
        let renderer: windows_core::InterfaceRef<'_, IDWriteTextRenderer> = self.as_interface_ref();
        // SAFETY: a COM call with the arguments DirectWrite gave us.
        let result = unsafe {
            object.Draw(
                (!context.is_null()).then_some(context),
                &*renderer,
                x,
                y,
                sideways.as_bool(),
                rtl.as_bool(),
                effect.as_ref(),
            )
        };
        self.sign.set(None);
        result
    }
}

/// An attachment's placeholder: an inline object of its size, all above
/// the baseline.
#[implement(IDWriteInlineObject)]
struct Placeholder {
    width: f32,
    height: f32,
}

impl IDWriteInlineObject_Impl for Placeholder_Impl {
    fn Draw(
        &self,
        _context: *const c_void,
        _renderer: Ref<IDWriteTextRenderer>,
        _x: f32,
        _y: f32,
        _sideways: BOOL,
        _rtl: BOOL,
        _effect: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn GetMetrics(&self) -> windows::core::Result<DWRITE_INLINE_OBJECT_METRICS> {
        Ok(DWRITE_INLINE_OBJECT_METRICS {
            width: self.width,
            height: self.height,
            baseline: self.height,
            supportsSideways: false.into(),
        })
    }

    fn GetOverhangMetrics(&self) -> windows::core::Result<DWRITE_OVERHANG_METRICS> {
        Ok(DWRITE_OVERHANG_METRICS::default())
    }

    fn GetBreakConditions(
        &self,
        before: *mut DWRITE_BREAK_CONDITION,
        after: *mut DWRITE_BREAK_CONDITION,
    ) -> windows::core::Result<()> {
        // SAFETY: DirectWrite passes valid out pointers.
        unsafe {
            *before = DWRITE_BREAK_CONDITION_NEUTRAL;
            *after = DWRITE_BREAK_CONDITION_NEUTRAL;
        }
        Ok(())
    }
}

// --- The engine ---------------------------------------------------------------------------

/// A span's line box: its primary font's ascent and descent (points),
/// its `lineHeight` (0: the font's), and its `verticalAlign` baseline shift
/// (points; positive raises).
#[derive(Debug, Clone, Copy)]
struct SpanBox {
    start: u32,
    end: u32,
    ascent: f32,
    descent: f32,
    line_height: f32,
    baseline_shift: f32,
}

impl SpanBox {
    /// Its extent above and below the baseline: the font's, shifted by
    /// `baseline_shift` when non-zero (matching CoreText and Android so a
    /// small shifted span keeps a fixed `lineHeight` when it fits), else
    /// with an explicit line height spread evenly above and below (as Pango
    /// and CSS do).
    fn extents(&self) -> (f32, f32) {
        if self.baseline_shift != 0.0 {
            (
                (self.ascent + self.baseline_shift).max(0.0),
                (self.descent - self.baseline_shift).max(0.0),
            )
        } else if self.line_height > 0.0 {
            let half = (self.line_height - self.ascent - self.descent) / 2.0;
            (self.ascent + half, self.descent + half)
        } else {
            (self.ascent, self.descent)
        }
    }
}

/// An attachment as its line holds it: placed by its `verticalAlign` in
/// its placeholder's font (`TextAttachment::ascent` and `extent`).
#[derive(Debug, Clone, Copy)]
struct AttachmentBox {
    /// Its placeholder (UTF-16 offset).
    index: u32,
    width: f32,
    height: f32,
    /// How far its top is above the baseline.
    top: f32,
    /// What its line reserves above and below the baseline.
    up: f32,
    down: f32,
}

/// A part of the original text placed in a layout's text: `(start, end)`
/// of the original at offset `at`.
type Piece = (u32, u32, u32);

/// The extent (left, right) of a run's glyphs that are not trailing
/// whitespace.
type Ink = Option<(f32, f32)>;

/// A layout of a text cut for an ellipsis of our own (`head`, `middle`,
/// the end of a paragraph).
struct Cut {
    layout: IDWriteTextLayout,
    placeholders: Vec<IDWriteInlineObject>,
    /// Its leading margins, where they are in its text.
    indents: Vec<(u32, IDWriteInlineObject)>,
    /// The parts of the original text it holds.
    pieces: Vec<Piece>,
    /// Its text.
    text: Vec<u16>,
    /// Original UTF-16 offset where this cut begins (`0` for whole-layout cuts).
    origin: u32,
    /// The synthetic ellipsis's laid-out UTF-16 offset and baseline shift.
    ellipsis: Option<(u32, f32)>,
}

/// Result of cutting a text for an ellipsis.
enum LastLineCut {
    /// `head` / `middle` cut replacing only the last visible line, plus the
    /// line-box metrics of the ellipsis style.
    Last(Cut, SpanBox),
    /// Paragraph-end tail fallback replacing the whole layout (`None` when
    /// only measuring).
    Whole(Option<Cut>),
}

/// The paragraphs of `text` as `(start, content end, end)` UTF-16 ranges:
/// `end` includes the break characters that start the next paragraph, and
/// a paragraph with no content has `start == content end`.
fn paragraphs(text: &[u16]) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < text.len() {
        let break_len = match text[i] {
            // CR LF is one break.
            0x0D => {
                if text.get(i + 1) == Some(&0x0A) {
                    2
                } else {
                    1
                }
            }
            0x0A | 0x2029 => 1,
            _ => {
                i += 1;
                continue;
            }
        };
        let content_end = i;
        i += break_len;
        out.push((start as u32, content_end as u32, i as u32));
        start = i;
    }
    if start < text.len() {
        out.push((start as u32, text.len() as u32, text.len() as u32));
    }
    out
}

/// A text with its leading margins (`textIndent`): what a layout is made of,
/// the parts of the original in it, the original offset of each of its
/// offsets, and where its margins are.
#[derive(Clone)]
struct Indented {
    /// The text the layout is made of (empty when there are no margins: the
    /// original text is then the layout's).
    text: Vec<u16>,
    /// The parts of the original text in [`Self::text`].
    pieces: Vec<Piece>,
    /// The original offset of each offset of [`Self::text`] (empty: the
    /// same).
    map: Vec<u32>,
    /// Where the leading margins are in [`Self::text`].
    indent_at: Vec<u32>,
    /// Width of each leading margin (points).
    indent_width: f32,
}

impl Indented {
    /// A text without margins: layouts are made of the original text itself.
    fn plain(len: u32) -> Self {
        Self {
            text: Vec::new(),
            pieces: vec![(0, len, 0)],
            map: Vec::new(),
            indent_at: Vec::new(),
            indent_width: 0.0,
        }
    }

    /// The text a layout is made of: `text` itself unless margins were
    /// added.
    fn laid<'a>(&'a self, text: &'a [u16]) -> &'a [u16] {
        if self.indent_at.is_empty() {
            text
        } else {
            &self.text
        }
    }

    /// Builds the zero-height DirectWrite inline objects for every leading
    /// margin on demand.
    fn inline_objects(&self) -> Vec<(u32, IDWriteInlineObject)> {
        self.indent_at
            .iter()
            .map(|&at| {
                (
                    at,
                    Placeholder {
                        width: self.indent_width,
                        height: 0.0,
                    }
                    .into(),
                )
            })
            .collect()
    }
}

/// What `DWriteTextEngine::build` lays out: the text (a cut's own when it
/// is one), the parts of the original in it, its ellipsis and its inline
/// objects.
struct Block<'a> {
    /// The text the layout is made of.
    text: &'a [u16],
    /// The parts of the original text in it.
    pieces: &'a [Piece],
    /// The ellipsis set at its offset, in the style there.
    ellipsis: Option<(u32, ResolvedTextStyle)>,
    /// The attachments' inline objects.
    placeholders: &'a [IDWriteInlineObject],
    /// The leading margins, where they are in [`Self::text`].
    indents: &'a [(u32, IDWriteInlineObject)],
}

/// `text` with a leading margin of `indent` points before every non-empty
/// paragraph (`textIndent`).
fn indented(text: &[u16], indent: f32) -> Indented {
    let mut laid: Vec<u16> = Vec::with_capacity(text.len() + 8);
    let mut pieces = Vec::new();
    let mut indent_at = Vec::new();
    for (start, content_end, end) in paragraphs(text) {
        let margin = start < content_end;
        if margin {
            let at = laid.len() as u32;
            laid.push(0xFFFC);
            indent_at.push(at);
        }
        let at = laid.len() as u32;
        laid.extend_from_slice(&text[start as usize..end as usize]);
        pieces.push((start, end, at));
    }
    let map = offset_map(&pieces, laid.len());
    Indented {
        text: laid,
        pieces,
        map,
        indent_at,
        indent_width: indent,
    }
}

/// The original offset of each offset of a layout made of `pieces` starting
/// at `origin`: each piece's own offsets, and the character before it for what
/// stands between pieces (a margin's paragraph starts right after it, and an
/// ellipsis stands for the first character it cuts), as [`from_cut_from`].
fn offset_map_from(pieces: &[Piece], len: usize, origin: u32) -> Vec<u32> {
    let mut map = vec![origin; len + 1];
    let mut next = 0usize;
    let mut before = origin;
    for &(s, e, at) in pieces {
        let (s, e, at) = (s as usize, e as usize, at as usize);
        map[next..at].fill(before);
        for (k, slot) in map[at..at + (e - s)].iter_mut().enumerate() {
            *slot = (s + k) as u32;
        }
        next = at + (e - s);
        before = e as u32;
    }
    map[next.min(len)..].fill(before);
    map
}

/// The original offset of each offset of a layout made of `pieces`: each
/// piece's own offsets, and the character before it for what stands
/// between pieces (a margin's paragraph starts right after it, and an
/// ellipsis stands for the first character it cuts), as [`from_cut`].
fn offset_map(pieces: &[Piece], len: usize) -> Vec<u32> {
    offset_map_from(pieces, len, 0)
}

/// True for paragraph separators handled by [`paragraphs`] and last-line cuts.
fn is_para_sep(unit: u16) -> bool {
    matches!(unit, 0x0A | 0x0D | 0x2029)
}

/// Cluster-safe UTF-16 boundaries in `units`, offset by `start`, keeping
/// surrogate pairs and emoji sequences intact.
fn cluster_bounds(units: &[u16], start: u32) -> Vec<u32> {
    let mut bounds = Vec::with_capacity(units.len() + 1);
    let mut i = 0usize;
    while i < units.len() {
        bounds.push(start + i as u32);
        let (len, _) = emoji_cluster_utf16(&units[i..]);
        i += len.max(1);
    }
    bounds.push(start + units.len() as u32);
    bounds
}

/// True when `metrics` (the first `shown` lines of a layout with `total` lines)
/// need truncation on the last visible line.
fn needs_cut(metrics: &[DWRITE_LINE_METRICS], total: usize) -> bool {
    metrics
        .last()
        .is_some_and(|last| total > metrics.len() || last.isTrimmed.as_bool())
}

/// True for the characters that end a line (DirectWrite gives them
/// glyphs of their own, which draw nothing).
fn is_break(unit: Option<&u16>) -> bool {
    unit.and_then(|&u| char::from_u32(u32::from(u)))
        .is_some_and(nsh_core::TextLineBreak::is_mandatory)
}

/// True for whitespace stripped before a trimming ellipsis so an end
/// ellipsis never follows a space.
fn is_trim_space(unit: Option<&u16>) -> bool {
    unit.and_then(|&u| char::from_u32(u32::from(u)))
        .is_some_and(char::is_whitespace)
}

/// The line metrics of a configured layout.
fn line_metrics(layout: &IDWriteTextLayout, buf: &mut Vec<DWRITE_LINE_METRICS>) {
    if buf.is_empty() {
        buf.resize(4, DWRITE_LINE_METRICS::default());
    }
    let mut count = 0u32;
    // SAFETY: COM calls with a buffer of the length passed.
    unsafe {
        if layout.GetLineMetrics(Some(buf), &mut count).is_err() && count as usize > buf.len() {
            buf.resize(count as usize, DWRITE_LINE_METRICS::default());
            let _ = layout.GetLineMetrics(Some(buf), &mut count);
        }
    }
    buf.truncate(count as usize);
}

/// Maximum number of recently width-reflowed text nodes allowed to keep their
/// DirectWrite shaping state resident across live-resize / split-view drag
/// frames. Static initial layouts and same-width re-layouts release
/// immediately; hot entries also expire after [`HOT_REFLOW_TTL`] of quiet.
const MAX_HOT_REFLOW: usize = 128;
const HOT_REFLOW_TTL: Duration = Duration::from_secs(2);

/// Transient DirectWrite resources for measuring and laying out a
/// [`Prepared`] text: built lazily on first `measure` / `layout`, released
/// once static `layout` finishes recording glyph runs into [`WinLayout`], and
/// retained in the engine's bounded [`HotReflowCache`] while the node is
/// actively reflowing across width changes.
struct DWriteState {
    layout: IDWriteTextLayout,
    format: IDWriteTextFormat,
    placeholders: Vec<IDWriteInlineObject>,
    indents: Vec<(u32, IDWriteInlineObject)>,
    /// The width of an ellipsis at the end of a paragraph (0: none).
    ellipsis_width: f32,
    /// Whether spans have different fallback family lists and need per-span
    /// `MapCharacters` resolution instead of a format-wide fallback.
    per_span_fallback: bool,
}

/// Shared context for mapping explicit per-span fallback families in `build`.
struct SpanFallback<'a> {
    layout: &'a IDWriteTextLayout,
    text: &'a [u16],
    custom: Option<&'a IDWriteFontCollection>,
    locale: &'a [u16],
    reading_direction: DWRITE_READING_DIRECTION,
}

/// Engine-thread-only transient shaping state shared weakly with
/// [`HotReflowCache`] so LRU eviction or idle expiry can release COM layouts
/// and line-metrics capacity without holding strong references to [`Prepared`].
struct PreparedTransient {
    dwrite: RefCell<Option<DWriteState>>,
    /// Line metrics of the last configuration (a reused buffer).
    lines: RefCell<Vec<DWRITE_LINE_METRICS>>,
    /// Latest sequence token registered in [`HotReflowCache`], or `0` when
    /// not tracked there.
    hot_seq: Cell<u64>,
}

impl PreparedTransient {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            dwrite: RefCell::new(None),
            lines: RefCell::new(Vec::new()),
            hot_seq: Cell::new(0),
        })
    }

    fn release(&self) {
        *self.dwrite.borrow_mut() = None;
        let mut lines = self.lines.borrow_mut();
        lines.clear();
        lines.shrink_to_fit();
        self.hot_seq.set(0);
    }
}

struct HotReflowEntry {
    seq: u64,
    touched_at: Instant,
    slot: Weak<PreparedTransient>,
}

/// Bounded LRU + idle-TTL cache of recently width-reflowed [`Prepared`] nodes
/// so live window resize / split-view drag reuses `IDWriteTextLayout` without
/// paying per-frame COM reconstruction while resting text keeps zero layouts.
#[derive(Default)]
struct HotReflowCache {
    next_seq: u64,
    ring: VecDeque<HotReflowEntry>,
}

impl HotReflowCache {
    fn touch(&mut self, slot: &Rc<PreparedTransient>, now: Instant) {
        self.sweep_expired(now);
        let current = slot.hot_seq.get();
        if current != 0
            && let Some(back) = self.ring.back_mut()
            && back.seq == current
        {
            back.touched_at = now;
            return;
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.next_seq == 0 {
            self.next_seq = 1;
        }
        let seq = self.next_seq;
        slot.hot_seq.set(seq);
        self.ring.push_back(HotReflowEntry {
            seq,
            touched_at: now,
            slot: Rc::downgrade(slot),
        });
        if self.ring.len() > MAX_HOT_REFLOW {
            self.compact();
            while self.ring.len() > MAX_HOT_REFLOW {
                if let Some(entry) = self.ring.pop_front()
                    && let Some(old) = entry.slot.upgrade()
                    && old.hot_seq.get() == entry.seq
                {
                    old.release();
                }
            }
        }
    }

    fn sweep_expired(&mut self, now: Instant) {
        while let Some(front) = self.ring.front() {
            match front.slot.upgrade() {
                None => {
                    self.ring.pop_front();
                }
                Some(slot) if slot.hot_seq.get() != front.seq => {
                    self.ring.pop_front();
                }
                Some(slot) if now.saturating_duration_since(front.touched_at) >= HOT_REFLOW_TTL => {
                    self.ring.pop_front();
                    slot.release();
                }
                Some(_) => break,
            }
        }
    }

    fn compact(&mut self) {
        self.ring.retain(|entry| {
            entry
                .slot
                .upgrade()
                .is_some_and(|slot| slot.hot_seq.get() == entry.seq)
        });
    }

    fn clear(&mut self) {
        while let Some(entry) = self.ring.pop_front() {
            if let Some(slot) = entry.slot.upgrade()
                && slot.hot_seq.get() == entry.seq
            {
                slot.release();
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ReleasePolicy {
    /// Keep DirectWrite state resident without updating reflow width history
    /// (used by `first_baseline` so the following `layout` reuses it).
    Keep,
    /// Release immediately on initial layout or same-width re-layout; keep in
    /// the bounded [`HotReflowCache`] on width-changing reflows.
    Adaptive,
}

fn width_bits(w: f32) -> u32 {
    if w == 0.0 { 0 } else { w.to_bits() }
}

/// What [`DWriteTextEngine::prepare`] makes.
pub struct Prepared {
    text: Vec<u16>,
    /// The text a layout is made of: the block's own, with a leading margin
    /// in front of every non-empty paragraph when it has a `textIndent`.
    indented: Indented,
    rtl: bool,
    paragraphs: bool,
    ellipsis: bool,
    /// Lazily created DirectWrite layout/format and line-metrics buffer
    /// (engine thread only).
    transient: Rc<PreparedTransient>,
    /// Most recent `max_width` constraint passed to [`TextEngine::measure`]
    /// prior to [`TextEngine::layout`].
    pending_measure_width: Cell<Option<u32>>,
    /// `(layout_width_bits, measure_width_bits)` of the most recent
    /// [`TextEngine::layout`] call, used to distinguish static / same-width
    /// layouts from active width reflows (even when a short line's measured
    /// intrinsic width stays constant while the container width changes).
    last_layout_key: Cell<Option<(u32, Option<u32>)>>,
    spans: Vec<SpanBox>,
    /// The line box empty text falls back to: the root font's natural box,
    /// or its strut box with a fixed `lineHeight`.
    base: (f32, f32),
    /// The root paragraph's fixed strut box (`lineHeight`; `None`: none),
    /// the minimum of every line.
    strut: Option<(f32, f32)>,
    /// The attachments, in order.
    attachments: Vec<AttachmentBox>,
    no_wrap: bool,
    max_lines: u32,
    /// `head` / `middle` ellipses are made by cutting the last visible line.
    cut: bool,
    /// The content, kept to build DirectWrite state lazily on demand (and
    /// rebuild after `layout` releases it, e.g. on resize) and for cut layouts.
    attributed: Box<AttributedText>,
    /// The base style's size (lines without runs).
    base_size: f32,
    /// The paragraphs before this text, kept typeset: it is the tail of a
    /// text that grew ([`grown`]).
    grown: Option<Rc<grown::Grown>>,
    /// Per-direction chunks when `writing_direction` is `None` and paragraphs
    /// resolve to both LTR and RTL. `None` keeps the single-layout fast path.
    bidi: Option<Vec<BidiChunk>>,
}

/// A maximal contiguous run of paragraphs sharing one resolved base direction.
struct BidiChunk {
    start: u32,
    rtl: bool,
    prepared: Prepared,
}

impl Prepared {
    /// The text its layout is made of.
    fn laid(&self) -> &[u16] {
        self.indented.laid(&self.text)
    }

    /// The original offset of the offset `laid` of its layout.
    fn orig(&self, laid: u32) -> u32 {
        self.indented
            .map
            .get(laid as usize)
            .copied()
            .unwrap_or(laid)
    }

    fn has_dwrite(&self) -> bool {
        self.transient.dwrite.borrow().is_some()
            || self
                .bidi
                .as_ref()
                .is_some_and(|chunks| chunks.iter().any(|c| c.prepared.has_dwrite()))
    }

    #[cfg(test)]
    fn lines_capacity(&self) -> usize {
        self.transient.lines.borrow().capacity()
    }
}

/// What resolves a family: `(fontFamily, weight, italic)`.
type FaceKey = (Option<FontFamily>, u16, bool);

/// The text engine of a surface (one per engine thread). Made without a
/// window, it measures text as a surface does (headless layout checks).
pub struct DWriteTextEngine {
    factory: IDWriteFactory2,
    system: Option<IDWriteFontCollection>,
    ui_family: Arc<str>,
    /// Resolved families by `(fontFamily, weight, italic)`.
    faces: RefCell<FxHashMap<FaceKey, Rc<Face>>>,
    /// Fonts runs are set in, by face and size.
    fonts: RefCell<FxHashMap<(usize, u32), Arc<FontInfo>>>,
    /// Typographies by variant and explicit feature settings.
    typographies: RefCell<
        FxHashMap<(nsh_core::FontVariant, nsh_core::FontFeatureSettings), IDWriteTypography>,
    >,
    /// The registered fonts as of [`FONT_GENERATION`].
    custom: RefCell<(u64, Option<IDWriteFontCollection>)>,
    /// Bounded LRU/TTL retention set for nodes currently reflowing width.
    hot_reflow: RefCell<HotReflowCache>,
    /// Test-set clock for hot-reflow touches and sweeps: when set,
    /// [`layout_at`]'s retention touch stamps this instant and idle sweeps
    /// compare against it instead of the wall clock, so the bounded-cache
    /// test is deterministic on slow runners. `None` outside tests.
    hot_reflow_clock: Cell<Option<Instant>>,
    /// The recent texts that grew, the latest first ([`grown`]).
    grown: RefCell<Vec<Rc<grown::Grown>>>,
}

/// The paragraph's base direction from its first strong character outside
/// directional isolates (UAX #9 rules P2 and P3): `Some(true)` for `R`/`AL`,
/// `Some(false)` for `L`, or `None` when none appears before a paragraph
/// separator.
fn paragraph_strong_rtl(units: &[u16]) -> Option<bool> {
    use unicode_bidi::BidiClass::{AL, B, FSI, L, LRI, PDI, R, RLI};
    let mut isolates = 0u32;
    for c in char::decode_utf16(units.iter().copied()) {
        // An unpaired surrogate is no strong character.
        let Ok(c) = c else { continue };
        match unicode_bidi::bidi_class(c) {
            LRI | RLI | FSI => isolates += 1,
            PDI => isolates = isolates.saturating_sub(1),
            L if isolates == 0 => return Some(false),
            R | AL if isolates == 0 => return Some(true),
            B => break,
            _ => {}
        }
    }
    None
}

/// Maximal contiguous UTF-16 ranges `(start, end, rtl)` of paragraphs sharing
/// a resolved base direction when `writing_direction` is `None`.
///
/// Reuses [`paragraphs`] (`\r`, `\n`, `\r\n`, and `U+2029`) so chunks match
/// DirectWrite's paragraph breaks and keep `U+2028` within its paragraph.
/// `U+0085` is not split here to stay aligned with [`paragraphs`] and `grown`.
fn direction_chunks(units: &[u16], default_rtl: bool) -> Vec<(u32, u32, bool)> {
    let mut chunks: Vec<(u32, u32, bool)> = Vec::new();
    for (start, content_end, end) in paragraphs(units) {
        let rtl = paragraph_strong_rtl(&units[start as usize..content_end as usize])
            .unwrap_or(default_rtl);
        if let Some(last) = chunks.last_mut()
            && last.2 == rtl
        {
            last.1 = end;
        } else {
            chunks.push((start, end, rtl));
        }
    }
    chunks
}

/// `t`'s UTF-16 units `start..end` as a standalone [`AttributedText`] with
/// `writing_direction` and `t`'s root strut, plus their rebased alignments
/// (`align` and `baseline`; pass the original alignments with `start` as
/// `alignment_base` to `prepare_single` to preserve `shift`, whose setter is
/// crate-private in `nsh-core`).
fn slice_text(
    t: &AttributedText,
    units: &[u16],
    alignments: &nsh_core::AttachmentAlignments,
    writing_direction: Option<bool>,
    (start, end): (u32, u32),
) -> (AttributedText, nsh_core::AttachmentAlignments) {
    let mut own = nsh_core::AttachmentAlignments::default();
    let mut attachments = Vec::new();
    for a in t
        .attachments
        .iter()
        .filter(|a| (start..end).contains(&a.index))
    {
        own.set(a.index - start, alignments.get(a.index));
        own.set_baseline(a.index - start, alignments.baseline(a.index));
        attachments.push(nsh_core::TextAttachment {
            index: a.index - start,
            ..*a
        });
    }
    let text = AttributedText {
        text: String::from_utf16_lossy(&units[start as usize..end as usize]),
        spans: t
            .spans
            .iter()
            .filter(|s| s.start < end && s.end > start)
            .map(|s| TextSpan {
                start: s.start.max(start) - start,
                end: s.end.min(end) - start,
                style: s.style,
            })
            .collect(),
        attachments,
        paragraph_strut: Some(t.paragraph_strut_or_first()),
        align: t.align,
        max_lines: t.max_lines,
        ellipsize: t.ellipsize,
        no_wrap: t.no_wrap,
        writing_direction,
        rtl: t.rtl,
        locale: t.locale,
        ..AttributedText::default()
    };
    (text, own)
}

/// The index of the span containing the UTF-16 offset `index` (the last
/// one past the end).
fn span_at(spans: &[TextSpan], index: u32) -> usize {
    spans
        .partition_point(|s| s.end <= index)
        .min(spans.len().saturating_sub(1))
}

/// The baseline shift (points; positive raises) of the span containing the
/// UTF-16 offset `index` (the last one past the end).
fn span_shift(spans: &[SpanBox], index: u32) -> f32 {
    let i = spans
        .partition_point(|s| s.end <= index)
        .min(spans.len().saturating_sub(1));
    spans.get(i).map_or(0.0, |s| s.baseline_shift)
}

/// Where the original offset `index` is in a layout made of `pieces`.
fn to_cut(pieces: &[Piece], index: u32) -> Option<u32> {
    pieces
        .iter()
        .find(|&&(s, e, _)| index >= s && index < e)
        .map(|&(s, _, at)| at + index - s)
}

/// The original offset of `index` in a layout made of `pieces` starting at
/// `origin`: an ellipsis between them stands for the first character cut.
fn from_cut_from(pieces: &[Piece], index: u32, origin: u32) -> u32 {
    let mut gap = origin;
    for &(s, e, at) in pieces {
        if index < at {
            return gap;
        }
        if index < at + (e - s) {
            return s + index - at;
        }
        gap = e;
    }
    gap
}

/// The original offset of `index` in a layout made of `pieces`: an
/// ellipsis between them stands for the first character cut.
fn from_cut(pieces: &[Piece], index: u32) -> u32 {
    from_cut_from(pieces, index, 0)
}

fn range(start: u32, end: u32) -> DWRITE_TEXT_RANGE {
    DWRITE_TEXT_RANGE {
        startPosition: start,
        length: end.saturating_sub(start),
    }
}

fn create_typography(
    factory: &IDWriteFactory2,
    style: &ResolvedTextStyle,
) -> Option<IDWriteTypography> {
    // SAFETY: COM calls on live objects.
    unsafe {
        let typography = factory.CreateTypography().ok()?;
        for (tag, value) in style.font_feature_settings.effective(style.font_variant) {
            let _ = typography.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG(u32::from_le_bytes(tag)),
                parameter: value,
            });
        }
        Some(typography)
    }
}

/// Sets the variable font axes of `style` on a range of `layout`. The weight
/// and the italic go with them: axis values take the place of the weight and
/// style set on the layout.
fn apply_axes(layout: &IDWriteTextLayout, style: &ResolvedTextStyle, r: DWRITE_TEXT_RANGE) {
    let axes = style.font_variation_settings.axes();
    if axes.is_empty() {
        return;
    }
    // Windows 10 1709 and later: any Windows NSH runs on.
    let Ok(layout) = layout.cast::<IDWriteTextLayout4>() else {
        return;
    };
    let mut values = vec![(*b"wght", f32::from(style.font_weight))];
    if style.italic {
        values.extend([(*b"ital", 1.0), (*b"slnt", -20.0)]);
    }
    values.retain(|(tag, _)| axes.iter().all(|(set, _)| set != tag));
    values.extend_from_slice(axes);
    let values: Vec<_> = values
        .into_iter()
        .map(|(tag, value)| DWRITE_FONT_AXIS_VALUE {
            axisTag: DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(tag)),
            value,
        })
        .collect();
    // SAFETY: a COM call on a live object with a range of its text.
    let _ = unsafe { layout.SetFontAxisValues(&values, r) };
}

/// Inputs draw their placeholders with DirectWrite, separately from the
/// native RichEdit body. Keep the legacy placeholder typography unchanged
/// when only `fontVariant` is set.
pub(crate) fn apply_placeholder_typography(
    layout: &IDWriteTextLayout,
    style: &ResolvedTextStyle,
    len: u32,
) {
    if style.font_feature_settings != Default::default()
        && let Some(typography) = create_typography(&crate::gfx::dwrite(), style)
    {
        // SAFETY: COM calls on live objects with the placeholder's text range.
        let _ = unsafe { layout.SetTypography(&typography, range(0, len)) };
    }
    apply_axes(layout, style, range(0, len));
}

impl DWriteTextEngine {
    /// An engine whose default family is `ui_family`.
    pub(crate) fn new(ui_family: Arc<str>) -> Self {
        let factory = crate::gfx::dwrite();
        let mut system = None;
        // SAFETY: a COM call with a local out value.
        let _ = unsafe { factory.GetSystemFontCollection(&mut system, false) };
        DWriteTextEngine {
            factory,
            system,
            ui_family,
            faces: RefCell::default(),
            fonts: RefCell::default(),
            typographies: RefCell::default(),
            custom: RefCell::new((u64::MAX, None)),
            hot_reflow: RefCell::default(),
            hot_reflow_clock: Cell::new(None),
            grown: RefCell::default(),
        }
    }

    fn sweep_hot_reflow(&self) {
        // A pinned test clock also drives the sweep: touches stamp the
        // pinned instant, so judging them against the wall clock would
        // expire early entries once a slow loop outlasts the TTL.
        let now = || self.hot_reflow_clock.get().unwrap_or_else(Instant::now);
        if !self.hot_reflow.borrow().ring.is_empty() {
            self.hot_reflow.borrow_mut().sweep_expired(now());
        }
        if !self.grown.borrow().is_empty() {
            self.sweep_grown(now());
        }
    }

    #[cfg(test)]
    fn sweep_hot_reflow_at(&self, now: Instant) {
        self.hot_reflow.borrow_mut().sweep_expired(now);
    }

    /// Pins the instant the hot-reflow retention touches stamp and idle
    /// sweeps compare against (tests): with a clock pinned, `layout_at`'s
    /// touches share one instant and never expire mid-loop, so laying
    /// out more nodes than [`MAX_HOT_REFLOW`] stays deterministic even when
    /// the loop outlasts [`HOT_REFLOW_TTL`] on a slow runner.
    #[cfg(test)]
    fn set_hot_reflow_clock(&self, now: Instant) {
        self.hot_reflow_clock.set(Some(now));
    }

    /// Releases a clock pinned by [`Self::set_hot_reflow_clock`].
    #[cfg(test)]
    fn clear_hot_reflow_clock(&self) {
        self.hot_reflow_clock.set(None);
    }

    /// The height of a line in `style` when it sets no line height, as this
    /// engine stacks lines: its font's ascent and descent, whatever font a
    /// character falls back to.
    pub(crate) fn natural_line_height(&self, style: &ResolvedTextStyle) -> f32 {
        let m = self.face(style).metrics;
        (m.ascent + m.descent) * style.font_size.0
    }

    /// The registered fonts' collection, current.
    fn custom(&self) -> Option<IDWriteFontCollection> {
        let generation = FONT_GENERATION.load(Ordering::Acquire);
        let mut custom = self.custom.borrow_mut();
        if custom.0 != generation {
            *custom = (generation, custom_collection());
            // Families resolve differently now (one may have been missing).
            self.faces.borrow_mut().clear();
            self.hot_reflow.borrow_mut().clear();
        }
        custom.1.clone()
    }

    /// The installed family `style` is set in.
    fn face(&self, style: &ResolvedTextStyle) -> Rc<Face> {
        self.face_in(style, self.custom().as_ref())
    }

    fn face_in(
        &self,
        style: &ResolvedTextStyle,
        custom: Option<&IDWriteFontCollection>,
    ) -> Rc<Face> {
        let key = (style.font_family, style.font_weight, style.italic);
        if let Some(face) = self.faces.borrow().get(&key) {
            return face.clone();
        }
        let names = match style.font_family {
            Some(f) => family_names(&f.name(), &self.ui_family),
            None => vec![self.ui_family.to_string()],
        };
        let (weight, italic) = (style.font_weight, style.italic);
        let find = |name: &str| -> Option<Face> {
            if let Some(c) = custom
                && let Some(metrics) = find_font(c, name, weight, italic)
            {
                return Some(Face {
                    name: name.into(),
                    custom: true,
                    metrics,
                    fallback_families: Box::new([]),
                    fallback: None,
                    span_fallback: OnceCell::new(),
                    presentation: OnceCell::new(),
                });
            }
            let metrics = find_font(self.system.as_ref()?, name, weight, italic)?;
            Some(Face {
                name: name.into(),
                custom: false,
                metrics,
                fallback_families: Box::new([]),
                fallback: None,
                span_fallback: OnceCell::new(),
                presentation: OnceCell::new(),
            })
        };
        let mut face = names
            .iter()
            .find_map(|n| find(n))
            .or_else(|| names.iter().find_map(|n| alias(n).and_then(find)))
            .unwrap_or_else(|| {
                // Not installed: DirectWrite falls back per character;
                // lines take the UI font's metrics.
                let metrics = self
                    .system
                    .as_ref()
                    .and_then(|s| find_font(s, &self.ui_family, weight, italic))
                    .unwrap_or(DEFAULT_METRICS);
                Face {
                    name: names[0].as_str().into(),
                    custom: false,
                    metrics,
                    fallback_families: Box::new([]),
                    fallback: None,
                    span_fallback: OnceCell::new(),
                    presentation: OnceCell::new(),
                }
            });
        // The list's other families the system has, in order.
        let mut others: Vec<(HSTRING, bool)> = Vec::new();
        for found in names
            .iter()
            .filter_map(|n| find(n).or_else(|| alias(n).and_then(find)))
        {
            if found.name != face.name && !others.iter().any(|(n, _)| *n == found.name) {
                others.push((found.name, found.custom));
            }
        }
        face.fallback = self.fallback(&others, custom);
        face.fallback_families = others.into_boxed_slice();
        let face = Rc::new(face);
        self.faces.borrow_mut().insert(key, face.clone());
        face
    }

    /// A fallback that takes a character from the first of `families` (a
    /// name, and whether it is registered) that has it, then from the
    /// system's fallback; `None` without families.
    fn fallback(
        &self,
        families: &[(HSTRING, bool)],
        custom: Option<&IDWriteFontCollection>,
    ) -> Option<IDWriteFontFallback> {
        build_fallback(&self.factory, families, custom)
    }

    fn typography(&self, style: &ResolvedTextStyle) -> Option<IDWriteTypography> {
        let key = (style.font_variant, style.font_feature_settings);
        if let Some(t) = self.typographies.borrow().get(&key) {
            return Some(t.clone());
        }
        let typography = create_typography(&self.factory, style)?;
        let mut cache = self.typographies.borrow_mut();
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(key, typography.clone());
        Some(typography)
    }

    /// Whether any non-empty span has a different fallback family list from
    /// the paragraph base (so a single `IDWriteTextFormat1::SetFontFallback`
    /// would apply the wrong chain to some spans).
    fn needs_per_span_fallback(
        &self,
        t: &AttributedText,
        custom: Option<&IDWriteFontCollection>,
    ) -> bool {
        let base = t.paragraph_strut_or_first();
        let mut base_face: Option<Rc<Face>> = None;
        t.spans.iter().any(|span| {
            if span.start >= span.end {
                return false;
            }
            if span.style.font_family == base.font_family
                && span.style.font_weight == base.font_weight
                && span.style.italic == base.italic
            {
                return false;
            }
            let base_face = base_face.get_or_insert_with(|| self.face_in(&base, custom));
            self.face_in(&span.style, custom).fallback_families != base_face.fallback_families
        })
    }

    /// Maps characters in `r` that `face`'s primary font lacks through
    /// `face.fallback_families` alone, leaving uncovered characters for
    /// `format`'s native system fallback.
    fn apply_span_fallback(
        &self,
        ctx: &SpanFallback<'_>,
        r: DWRITE_TEXT_RANGE,
        face: &Face,
        style: &ResolvedTextStyle,
    ) {
        let Some(fallback) = face.span_fallback.get_or_init(|| {
            build_fallback_chain(&self.factory, &face.fallback_families, ctx.custom, false)
        }) else {
            return;
        };
        let base_collection = if face.custom {
            ctx.custom
        } else {
            self.system.as_ref()
        };
        // `MapCharacters` looks the base family up only in the collection it
        // is given (#6596), never falling back to the system collection.
        let Some(base_collection) = base_collection else {
            return;
        };
        let start = r.startPosition as usize;
        let Some(span_units) = ctx.text.get(start..start + r.length as usize) else {
            return;
        };
        let source: IDWriteTextAnalysisSource = FallbackSource {
            text: span_units.to_vec(),
            locale: ctx.locale.to_vec(),
            reading_direction: ctx.reading_direction,
        }
        .into();
        let len = r.length;
        let weight = DWRITE_FONT_WEIGHT(i32::from(style.font_weight));
        let style = font_style(style.italic);
        let primary = face.name.to_string_lossy();
        let mut pos = 0u32;
        // SAFETY: COM calls on live objects; `source` owns its buffers for
        // the loop and sub-ranges stay within `r` (inside `ctx.layout`).
        unsafe {
            while pos < len {
                let mut mapped = 0u32;
                let mut mapped_font: Option<IDWriteFont> = None;
                let mut scale = 1.0f32;
                if fallback
                    .MapCharacters(
                        &source,
                        pos,
                        len - pos,
                        Some(base_collection),
                        &face.name,
                        weight,
                        style,
                        DWRITE_FONT_STRETCH_NORMAL,
                        &mut mapped,
                        &mut mapped_font,
                        &mut scale,
                    )
                    .is_err()
                    || mapped == 0
                {
                    break;
                }
                if let Some(font) = mapped_font
                    && let Ok(family) = font.GetFontFamily()
                    && let Ok(names) = family.GetFamilyNames()
                    && let Some(mapped_name) = localized_name(&names)
                    && let Ok(mapped_collection) = family.GetFontCollection()
                {
                    let same_collection = mapped_collection.as_raw() == base_collection.as_raw();
                    if !same_collection || !mapped_name.eq_ignore_ascii_case(&primary) {
                        let sub = range(r.startPosition + pos, r.startPosition + pos + mapped);
                        let _ = ctx.layout.SetFontCollection(Some(&mapped_collection), sub);
                        let _ = ctx
                            .layout
                            .SetFontFamilyName(&HSTRING::from(&mapped_name), sub);
                    }
                }
                pos += mapped;
            }
        }
    }

    /// The paragraph format of `t`. When `format_fallback` is false, the
    /// format keeps Windows's system fallback so per-span chains can resolve
    /// without the paragraph base's fallback bleeding into other spans.
    fn format(
        &self,
        t: &AttributedText,
        rtl: bool,
        format_fallback: bool,
    ) -> Option<IDWriteTextFormat> {
        let base = t.paragraph_strut_or_first();
        let face = self.face(&base);
        let custom = if face.custom { self.custom() } else { None };
        let locale_name = t
            .locale
            .map(|locale| HSTRING::from(locale.as_str()))
            .unwrap_or_default();
        // SAFETY: COM calls on live objects with valid strings.
        unsafe {
            let format = self
                .factory
                .CreateTextFormat(
                    &face.name,
                    custom.as_ref(),
                    DWRITE_FONT_WEIGHT(i32::from(base.font_weight)),
                    font_style(base.italic),
                    DWRITE_FONT_STRETCH_NORMAL,
                    base.font_size.0.max(0.1),
                    &locale_name,
                )
                .ok()?;
            if format_fallback
                && let Some(fallback) = &face.fallback
                && let Ok(format1) = format.cast::<IDWriteTextFormat1>()
            {
                let _ = format1.SetFontFallback(fallback);
            }
            let (left, right) = if rtl {
                (
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )
            } else {
                (
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                )
            };
            let align: DWRITE_TEXT_ALIGNMENT = match t.align {
                // React Native: the right side in right-to-left layouts.
                TextAlign::Auto if t.rtl || rtl => right,
                TextAlign::Auto | TextAlign::Left => left,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => right,
                TextAlign::Justify => DWRITE_TEXT_ALIGNMENT_JUSTIFIED,
            };
            let _ = format.SetTextAlignment(align);
            let _ = format.SetReadingDirection(if rtl {
                DWRITE_READING_DIRECTION_RIGHT_TO_LEFT
            } else {
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
            });
            // Single-line text stays on one line so DirectWrite trims
            // character-by-character at the box width (matching CoreText,
            // Pango, StaticLayout, and Web) instead of word-wrapping a long
            // following token off line 1 before applying the ellipsis.
            let _ = format.SetWordWrapping(if t.no_wrap || t.max_lines == 1 {
                DWRITE_WORD_WRAPPING_NO_WRAP
            } else {
                DWRITE_WORD_WRAPPING_EMERGENCY_BREAK
            });
            let _ =
                format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, PITCH, PITCH_BASELINE);
            if t.max_lines > 0 && t.ellipsize != EllipsizeMode::Clip {
                // At the end of the last line that shows, and of lines
                // that do not wrap.
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let sign = self.factory.CreateEllipsisTrimmingSign(&format).ok();
                let _ = format.SetTrimming(&trimming, sign.as_ref());
            }
            Some(format)
        }
    }

    /// A layout of `block`'s text in `format`, with `t`'s spans.
    fn build(
        &self,
        t: &AttributedText,
        format: &IDWriteTextFormat,
        block: &Block<'_>,
        per_span_fallback: bool,
    ) -> Option<IDWriteTextLayout> {
        // SAFETY: COM calls on live objects with ranges inside the text.
        unsafe {
            let layout = self
                .factory
                .CreateTextLayout(block.text, format, UNBOUNDED_WIDTH, UNBOUNDED)
                .ok()?;
            let custom = self.custom();
            let locale: Vec<u16> = if per_span_fallback {
                t.locale
                    .as_ref()
                    .map(|l| {
                        l.as_str()
                            .encode_utf16()
                            .chain(std::iter::once(0))
                            .collect()
                    })
                    .unwrap_or_else(|| vec![0])
            } else {
                Vec::new()
            };
            let reading_direction = if per_span_fallback {
                format.GetReadingDirection()
            } else {
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
            };
            let fallback_ctx = per_span_fallback.then(|| SpanFallback {
                layout: &layout,
                text: block.text,
                custom: custom.as_ref(),
                locale: &locale,
                reading_direction,
            });
            let spacing: Option<IDWriteTextLayout1> = layout.cast().ok();
            let set_font_style = |r, style: &ResolvedTextStyle, reset_spacing: bool| {
                let _ = layout.SetFontSize(style.font_size.0.max(0.1), r);
                let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT(i32::from(style.font_weight)), r);
                let _ = layout.SetFontStyle(font_style(style.italic), r);
                // A zero on the base must also clear spacing set on a later modifier.
                if (reset_spacing || style.letter_spacing.0 != 0.0)
                    && let Some(s) = &spacing
                {
                    let _ = s.SetCharacterSpacing(0.0, style.letter_spacing.0, 0.0, r);
                }
            };
            let apply = |r: DWRITE_TEXT_RANGE, style: &ResolvedTextStyle| {
                if r.length == 0 {
                    return;
                }
                let face = self.face_in(style, custom.as_ref());
                let _ = layout.SetFontFamilyName(&face.name, r);
                // Restate the collection for every span: the range before it
                // may have been set in the registered fonts, and a family
                // name is only looked up in the collection in force.
                let collection = if face.custom {
                    custom.as_ref()
                } else {
                    self.system.as_ref()
                };
                let _ = layout.SetFontCollection(collection, r);
                if let Some(ctx) = &fallback_ctx
                    && !face.fallback_families.is_empty()
                {
                    self.apply_span_fallback(ctx, r, &face, style);
                }
                set_font_style(r, style, false);
                if (style.font_variant.0 != 0 || style.font_feature_settings != Default::default())
                    && let Some(typography) = self.typography(style)
                {
                    let _ = layout.SetTypography(&typography, r);
                }
                apply_axes(&layout, style, r);
            };
            // A merge walk: spans and pieces in order, whatever their
            // number (an indented text has a piece per paragraph).
            for &(s, e, at) in block.pieces {
                let mut i = t.spans.partition_point(|span| span.end <= s);
                while let Some(span) = t.spans.get(i) {
                    if span.start >= e {
                        break;
                    }
                    let (a, b) = (span.start.max(s), span.end.min(e));
                    if a < b {
                        apply(range(at + a - s, at + b - s), &span.style);
                    }
                    i += 1;
                }
            }
            if let Some((at, style)) = block.ellipsis {
                apply(range(at, at + 1), &style);
            }
            for (a, object) in t.attachments.iter().zip(block.placeholders) {
                if let Some(at) = to_cut(block.pieces, a.index) {
                    let _ = layout.SetInlineObject(object, range(at, at + 1));
                }
            }
            // The leading margins: a zero-height object that takes the
            // first line's start, so DirectWrite breaks and justifies the
            // rest of the line within what it leaves.
            for (at, object) in block.indents {
                let _ = layout.SetInlineObject(object, range(*at, *at + 1));
            }
            if let Some(first) = next_presentation(block.text, 0) {
                let default = ResolvedTextStyle::default();
                let mut pieces = block.pieces;
                apply_variation_selectors(
                    &layout,
                    block.text,
                    first,
                    custom.as_ref(),
                    |pos, cluster, fonts| {
                        // Clusters arrive in order. Keep the preceding piece for gaps.
                        while pieces.get(1).is_some_and(|&(_, _, at)| at <= pos) {
                            pieces = &pieces[1..];
                        }
                        let orig = from_cut(pieces, pos);
                        let (style, remaining) = t
                            .spans
                            .get(span_at(&t.spans, orig))
                            .map_or((&default, 0), |s| (&s.style, s.end.saturating_sub(orig)));
                        let face = self.face_in(style, custom.as_ref());
                        let stack = face.presentation.get_or_init(|| {
                            let family = style.font_family.map(FontFamily::name);
                            PresentationStack::new(
                                &fonts.system,
                                custom.as_ref(),
                                &self.ui_family,
                                family.as_deref(),
                                style.font_weight,
                                style.italic,
                            )
                        });
                        let family = stack.select(fonts, cluster)?;
                        let len = cluster.len() as u32;
                        // A change of metrics inside a cluster breaks DirectWrite ligatures.
                        if len > remaining && !cluster_has_vs15(cluster, 0) {
                            set_font_style(range(pos, pos + len), style, true);
                        }
                        Some(family)
                    },
                );
            }
            Some(layout)
        }
    }

    /// Builds `p`'s DirectWrite layout and format on demand if not currently
    /// resident; false when DirectWrite cannot create them.
    fn ensure_dwrite(&self, p: &Prepared) -> bool {
        if p.bidi.is_some() {
            return false;
        }
        if p.transient.dwrite.borrow().is_some() {
            return true;
        }
        let t = &p.attributed;
        let custom = self.custom();
        let per_span_fallback = self.needs_per_span_fallback(t, custom.as_ref());
        let Some(format) = self.format(t, p.rtl, !per_span_fallback) else {
            return false;
        };
        let placeholders: Vec<IDWriteInlineObject> = t
            .attachments
            .iter()
            .map(|a| {
                Placeholder {
                    width: a.width.0,
                    height: a.height.0,
                }
                .into()
            })
            .collect();
        let indents = p.indented.inline_objects();
        let Some(layout) = self.build(
            t,
            &format,
            &Block {
                text: p.laid(),
                pieces: &p.indented.pieces,
                ellipsis: None,
                placeholders: &placeholders,
                indents: &indents,
            },
            per_span_fallback,
        ) else {
            return false;
        };
        let ellipsis_width = if p.ellipsis && p.paragraphs {
            self.ellipsis_width(&format)
        } else {
            0.0
        };
        *p.transient.dwrite.borrow_mut() = Some(DWriteState {
            layout,
            format,
            placeholders,
            indents,
            ellipsis_width,
            per_span_fallback,
        });
        true
    }

    /// Sets `layout` up for `width` (`None`: unbounded) and returns
    /// how many of its lines show; their metrics are in `p.transient.lines`.
    fn configure_layout(
        &self,
        p: &Prepared,
        layout: &IDWriteTextLayout,
        width: Option<f32>,
    ) -> usize {
        let mut lines = p.transient.lines.borrow_mut();
        // SAFETY: COM calls on the engine thread's layout.
        unsafe {
            let _ = layout.SetMaxWidth(width.map_or(UNBOUNDED_WIDTH, |w| w.max(0.0)));
            let _ = layout.SetMaxHeight(match p.max_lines {
                0 => UNBOUNDED,
                n => n as f32 * PITCH,
            });
        }
        line_metrics(layout, &mut lines);
        match p.max_lines {
            0 => lines.len(),
            n => lines.len().min(n as usize),
        }
    }

    #[cfg(test)]
    fn configure(&self, p: &Prepared, width: Option<f32>) -> usize {
        if let Some(chunks) = &p.bidi {
            let mut total = 0usize;
            for (k, chunk) in chunks.iter().enumerate() {
                let is_last = k + 1 == chunks.len();
                total += self
                    .configure(&chunk.prepared, width)
                    .saturating_sub(usize::from(!is_last));
            }
            return match p.max_lines {
                0 => total,
                n => total.min(n as usize),
            };
        }
        if !self.ensure_dwrite(p) {
            return 0;
        }
        let dwrite = p.transient.dwrite.borrow();
        let Some(dw) = dwrite.as_ref() else {
            return 0;
        };
        self.configure_layout(p, &dw.layout, width)
    }

    /// The width of an ellipsis in `format`'s font.
    fn ellipsis_width(&self, format: &IDWriteTextFormat) -> f32 {
        // SAFETY: COM calls on live objects with a local out value.
        unsafe {
            let Ok(layout) =
                self.factory
                    .CreateTextLayout(&[0x2026], format, UNBOUNDED_WIDTH, UNBOUNDED)
            else {
                return 0.0;
            };
            let mut m = DWRITE_TEXT_METRICS::default();
            let _ = layout.GetMetrics(&mut m);
            m.widthIncludingTrailingWhitespace
        }
    }

    /// True when the last of `shown` configured lines of `p` ends a
    /// paragraph that lines after it continue: it gets an ellipsis of its
    /// own ([`DWriteTextEngine::paragraph_cut`]).
    fn ends_paragraph(p: &Prepared, ellipsis_width: f32, shown: usize) -> bool {
        let lines = p.transient.lines.borrow();
        ellipsis_width > 0.0
            && lines.len() > shown
            && shown > 0
            && lines[shown - 1].newlineLength > 0
            && !lines[shown - 1].isTrimmed.as_bool()
    }

    /// The line-box metrics of `style` for the UTF-16 range `start..end`.
    fn span_box(&self, start: u32, end: u32, style: &ResolvedTextStyle) -> SpanBox {
        let m = self.face(style).metrics;
        let size = style.font_size.0;
        SpanBox {
            start,
            end,
            ascent: m.ascent * size,
            descent: m.descent * size,
            line_height: style.line_height.0,
            baseline_shift: style.baseline_shift.0,
        }
    }

    /// The extents above and below the baseline of a last-line cut made from
    /// `pieces` and an ellipsis with `ellipsis` metrics.
    fn cut_line_box(p: &Prepared, pieces: &[Piece], ellipsis: SpanBox) -> (f32, f32) {
        let (mut ascent, mut descent) = p.strut.unwrap_or((f32::NEG_INFINITY, f32::NEG_INFINITY));
        let (e_up, e_down) = ellipsis.extents();
        ascent = ascent.max(e_up);
        descent = descent.max(e_down);
        let placeholders = |a: u32, b: u32| {
            p.attachments
                .iter()
                .filter(|t| t.index >= a && t.index < b)
                .count() as u32
        };
        for &(start, end, _) in pieces {
            if start >= end {
                continue;
            }
            let first = p.spans.partition_point(|s| s.end <= start);
            for s in p.spans[first..].iter().take_while(|s| s.start < end) {
                let (a, b) = (s.start.max(start), s.end.min(end));
                if (s.line_height <= 0.0 || s.baseline_shift != 0.0) && placeholders(a, b) >= b - a
                {
                    continue;
                }
                let (up, down) = s.extents();
                ascent = ascent.max(up);
                descent = descent.max(down);
            }
            for t in &p.attachments {
                if t.index >= start && t.index < end {
                    ascent = ascent.max(t.up);
                    descent = descent.max(t.down);
                }
            }
        }
        if ascent == f32::NEG_INFINITY {
            return p.base;
        }
        (ascent, descent)
    }

    /// The extents above and below the baseline of the line of `p` from
    /// `start` to `end` (UTF-16): those of the spans in it (spans that only
    /// hold attachments there aside) and of its attachments.
    fn line_box(p: &Prepared, start: u32, end: u32) -> (f32, f32) {
        let (mut ascent, mut descent) = p.strut.unwrap_or((f32::NEG_INFINITY, f32::NEG_INFINITY));
        let placeholders = |a: u32, b: u32| {
            p.attachments
                .iter()
                .filter(|t| t.index >= a && t.index < b)
                .count() as u32
        };
        if start >= end {
            // An empty line (the end of text ending in a line break): the
            // span it would continue.
            if let Some(s) = p.spans.get(
                p.spans
                    .partition_point(|s| s.end < start)
                    .min(p.spans.len().saturating_sub(1)),
            ) {
                let (up, down) = s.extents();
                ascent = ascent.max(up);
                descent = descent.max(down);
            }
        } else {
            let first = p.spans.partition_point(|s| s.end <= start);
            for s in p.spans[first..].iter().take_while(|s| s.start < end) {
                let (a, b) = (s.start.max(start), s.end.min(end));
                if (s.line_height <= 0.0 || s.baseline_shift != 0.0) && placeholders(a, b) >= b - a
                {
                    continue;
                }
                let (up, down) = s.extents();
                ascent = ascent.max(up);
                descent = descent.max(down);
            }
            for t in &p.attachments {
                if t.index >= start && t.index < end {
                    ascent = ascent.max(t.up);
                    descent = descent.max(t.down);
                }
            }
        }
        if ascent == f32::NEG_INFINITY {
            return p.base;
        }
        (ascent, descent)
    }

    /// The heights of the boxes of `lines`, the first lines of `p`'s
    /// configured layout.
    fn line_heights<'a>(
        p: &'a Prepared,
        lines: &'a [DWRITE_LINE_METRICS],
    ) -> impl Iterator<Item = f32> + 'a {
        let mut start = 0;
        lines.iter().map(move |l| {
            let end = start + l.length;
            let (a, d) = Self::line_box(p, p.orig(start), p.orig(end));
            start = end;
            a + d
        })
    }

    /// The metrics of a configured layout.
    fn metrics(layout: &IDWriteTextLayout) -> DWRITE_TEXT_METRICS {
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: a COM call with a local out value.
        let _ = unsafe { layout.GetMetrics(&mut m) };
        m
    }

    /// The width of the first `shown` lines of `p`'s configured layout,
    /// the last one `extra` wider.
    fn lines_width(p: &Prepared, layout: &IDWriteTextLayout, shown: usize, extra: f32) -> f32 {
        let lines = p.transient.lines.borrow();
        let mut buf = [DWRITE_HIT_TEST_METRICS::default(); 16];
        let mut width = 0.0f32;
        let mut start = 0;
        for (k, l) in lines[..shown].iter().enumerate() {
            let extra = if k + 1 == shown { extra } else { 0.0 };
            let mut count = 0;
            // SAFETY: a COM call with a local buffer of the length passed.
            let ok = unsafe {
                layout.HitTestTextRange(
                    start,
                    l.length - l.newlineLength,
                    0.0,
                    0.0,
                    Some(&mut buf),
                    &mut count,
                )
            }
            .is_ok();
            if ok {
                let n = (count as usize).min(buf.len());
                let left = buf[..n]
                    .iter()
                    .map(|m| m.left)
                    .fold(f32::INFINITY, f32::min);
                let right = buf[..n]
                    .iter()
                    .map(|m| m.left + m.width)
                    .fold(f32::NEG_INFINITY, f32::max);
                if right > left {
                    width = width.max(right - left + extra);
                }
            }
            start += l.length;
        }
        width
    }

    /// What runs in `face` at `size` points are drawn with.
    fn font_info(&self, face: &IDWriteFontFace, size: f32) -> Arc<FontInfo> {
        let key = (face.as_raw() as usize, size.to_bits());
        if let Some(info) = self.fonts.borrow().get(&key) {
            return info.clone();
        }
        let mut m = DWRITE_FONT_METRICS::default();
        // SAFETY: COM calls on a live face with a local out value.
        let color = unsafe {
            face.GetMetrics(&mut m);
            face.cast::<IDWriteFontFace2>()
                .is_ok_and(|f| f.IsColorFont().as_bool())
        };
        let em = f32::from(m.designUnitsPerEm.max(1));
        let scale = size / em;
        let metrics = Metrics::of(&m);
        let info = Arc::new(FontInfo {
            face: Shared(face.clone()),
            size,
            // Where the browser puts it (`TextDecoration::auto_underline`),
            // its top y up from the baseline: descenders crossing the line
            // are skipped where it is drawn (`Painter::decorate`).
            underline: {
                let (top, thickness) = nsh_core::TextDecoration::auto_underline(size, None);
                (-top, thickness)
            },
            strikethrough: (
                f32::from(m.strikethroughPosition) * scale,
                f32::from(m.strikethroughThickness) * scale,
            ),
            cap_x: (metrics.cap * size, metrics.x * size),
            extents: (metrics.ascent * size, metrics.descent * size),
            color,
        });
        let mut fonts = self.fonts.borrow_mut();
        // Bounded: animated font sizes make new fonts every frame.
        if fonts.len() >= 256 {
            fonts.clear();
        }
        fonts.insert(key, info.clone());
        info
    }

    /// The color layers of a slice of a run in a color font, if it has color glyphs.
    fn color_layers_slice(
        &self,
        raw: &RawRun,
        slice: std::ops::Range<usize>,
    ) -> Option<Box<[Layer]>> {
        let glyphs = &raw.glyphs[slice.clone()];
        let advances = &raw.advances[slice.clone()];
        let offsets = &raw.offsets[slice];
        if glyphs.is_empty() {
            return None;
        }
        let run = DWRITE_GLYPH_RUN {
            // SAFETY: borrowed without a reference: the run does not outlive
            // `raw.face` and never releases it (`ManuallyDrop`).
            fontFace: unsafe { std::mem::transmute_copy(&raw.face) },
            fontEmSize: raw.size,
            glyphCount: glyphs.len() as u32,
            glyphIndices: glyphs.as_ptr(),
            glyphAdvances: advances.as_ptr(),
            glyphOffsets: offsets.as_ptr(),
            isSideways: false.into(),
            bidiLevel: raw.bidi,
        };
        // SAFETY: COM calls on live objects; each current run is read
        // before moving on.
        unsafe {
            let layers = match self.factory.TranslateColorGlyphRun(
                0.0,
                0.0,
                &run,
                None,
                DWRITE_MEASURING_MODE_NATURAL,
                None,
                0,
            ) {
                Ok(e) => e,
                Err(e) if e.code() == DWRITE_E_NOCOLOR => return None,
                Err(_) => return None,
            };
            let mut out = Vec::new();
            while layers.MoveNext().is_ok_and(|more| more.as_bool()) {
                let Ok(layer) = layers.GetCurrentRun() else {
                    break;
                };
                let Some(layer) = layer.as_ref() else { break };
                let g = &layer.glyphRun;
                let n = g.glyphCount as usize;
                let Some(face) = (*g.fontFace).clone() else {
                    continue;
                };
                if n == 0 {
                    continue;
                }
                let c = layer.runColor;
                out.push(Layer {
                    face: Shared(face),
                    size: g.fontEmSize,
                    glyphs: std::slice::from_raw_parts(g.glyphIndices, n).into(),
                    advances: if g.glyphAdvances.is_null() {
                        vec![0.0; n].into()
                    } else {
                        std::slice::from_raw_parts(g.glyphAdvances, n).into()
                    },
                    offsets: if g.glyphOffsets.is_null() {
                        vec![DWRITE_GLYPH_OFFSET::default(); n].into()
                    } else {
                        std::slice::from_raw_parts(g.glyphOffsets, n).into()
                    },
                    dx: layer.baselineOriginX,
                    dy: layer.baselineOriginY,
                    color: (layer.paletteIndex != 0xFFFF).then(|| {
                        let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                        Color::rgba(u(c.r), u(c.g), u(c.b), u(c.a))
                    }),
                });
            }
            Some(out.into())
        }
    }

    /// Draws `layout` into a recorder.
    fn record(
        layout: &IDWriteTextLayout,
        placeholders: &[IDWriteInlineObject],
        indents: &[(u32, IDWriteInlineObject)],
    ) -> Recording {
        let recorder = windows_core::ComObject::new(Recorder {
            placeholders: placeholders.iter().map(|p| p.as_raw() as usize).collect(),
            indents: indents.iter().map(|(_, o)| o.as_raw() as usize).collect(),
            out: RefCell::default(),
            sign: Cell::new(None),
        });
        let renderer: IDWriteTextRenderer = recorder.to_interface();
        // SAFETY: a COM call on the engine thread's layout.
        if let Err(err) = unsafe { layout.Draw(None, &renderer, 0.0, 0.0) } {
            log::warn!("text: cannot record a layout: {err}");
        }
        recorder.out.take()
    }

    /// A layout of `p`'s text up to `end` (the end of the paragraph its
    /// last shown line ends) with an ellipsis, `shown` lines high.
    fn paragraph_cut(
        &self,
        p: &Prepared,
        dw: &DWriteState,
        end: u32,
        width: f32,
        shown: usize,
    ) -> Option<Cut> {
        let t = &p.attributed;
        let format = &dw.format;
        // The piece the cut ends in, and where it ends in the layout's
        // text (the piece's paragraphs' margins come first).
        let k = p
            .indented
            .pieces
            .partition_point(|&(start, _, _)| start <= end)
            .checked_sub(1)?;
        let &(start, _, at) = p.indented.pieces.get(k)?;
        let laid_end = at + (end - start);
        let mut text = p.laid().get(..laid_end as usize)?.to_vec();
        text.push(0x2026);
        // The pieces up to the paragraph, the last one cut before its
        // line break.
        let mut pieces = p.indented.pieces[..=k].to_vec();
        pieces[k].1 = end;
        let indents: Vec<(u32, IDWriteInlineObject)> = dw
            .indents
            .iter()
            .take_while(|(at, _)| *at < laid_end)
            .cloned()
            .collect();
        let style = t
            .spans
            .get(span_at(&t.spans, end.saturating_sub(1)))
            .map_or_else(ResolvedTextStyle::default, |s| s.style);
        let placeholders: Vec<IDWriteInlineObject> = t
            .attachments
            .iter()
            .map(|a| {
                Placeholder {
                    width: a.width.0,
                    height: a.height.0,
                }
                .into()
            })
            .collect();
        let layout = self.build(
            t,
            format,
            &Block {
                text: &text,
                pieces: &pieces,
                ellipsis: Some((laid_end, style)),
                placeholders: &placeholders,
                indents: &indents,
            },
            dw.per_span_fallback,
        )?;
        // SAFETY: COM calls on a layout of this thread.
        unsafe {
            let _ = layout.SetMaxWidth(width.max(0.0));
            let _ = layout.SetMaxHeight(shown as f32 * PITCH);
        }
        Some(Cut {
            layout,
            placeholders,
            indents,
            pieces,
            text,
            origin: 0,
            ellipsis: Some((laid_end, style.baseline_shift.0)),
        })
    }

    /// A single-line layout replacing the last visible line of `p` with its
    /// head or middle cut out for an ellipsis to fit in `width` (`None`:
    /// unbounded, keeping every cluster in the prefix and suffix slices).
    /// Prefix lines `0..shown - 1` stay untouched in `dw.layout`.
    fn cut_last(
        &self,
        p: &Prepared,
        dw: &DWriteState,
        metrics: &[DWRITE_LINE_METRICS],
        width: Option<f32>,
        build_fallback: bool,
    ) -> Option<LastLineCut> {
        let shown = metrics.len();
        let last = metrics.last()?;
        let prefix_laid_end = metrics[..shown - 1].iter().map(|l| l.length).sum::<u32>();
        let last_orig_start = p.orig(prefix_laid_end);
        let text_len = p.text.len() as u32;
        let para_end = (last_orig_start as usize..p.text.len())
            .find(|&i| is_para_sep(p.text[i]))
            .map_or(text_len, |i| i as u32);
        let mut last_para_end = text_len;
        while last_para_end > 0 && is_para_sep(p.text[last_para_end as usize - 1]) {
            last_para_end -= 1;
        }
        // Only a trailing empty line (no non-empty text past `para_end`, and
        // the last shown line ends at a paragraph break untrimmed) falls back
        // to the tail paragraph cut.
        if last_para_end <= para_end && last.newlineLength > 0 && !last.isTrimmed.as_bool() {
            if !build_fallback {
                return Some(LastLineCut::Whole(None));
            }
            let laid_end = prefix_laid_end + last.length - last.newlineLength;
            let cut = self.paragraph_cut(
                p,
                dw,
                p.orig(laid_end),
                width.unwrap_or(UNBOUNDED_WIDTH),
                shown,
            );
            return Some(LastLineCut::Whole(cut));
        }
        let single_para = last_para_end <= para_end;
        let (last_para_start, last_para_end) = if single_para {
            (last_orig_start, para_end)
        } else {
            let start = (last_orig_start as usize..last_para_end as usize)
                .rfind(|&i| is_para_sep(p.text[i]))
                .map_or(last_orig_start, |i| i as u32 + 1);
            (start, last_para_end)
        };
        let t = &p.attributed;
        let format = &dw.format;
        let head = t.ellipsize == EllipsizeMode::Head;
        // Preserve `textIndent` only when line `shown - 1` starts an indented paragraph.
        let indent_obj = dw
            .indents
            .iter()
            .find(|&&(at, _)| at == prefix_laid_end)
            .map(|(_, obj)| obj);
        let shift = u32::from(indent_obj.is_some());
        let prefix_bounds = if single_para || !head {
            cluster_bounds(
                &p.text[last_orig_start as usize..para_end as usize],
                last_orig_start,
            )
        } else {
            Vec::new()
        };
        let suffix_bounds = if single_para {
            Vec::new()
        } else {
            cluster_bounds(
                &p.text[last_para_start as usize..last_para_end as usize],
                last_para_start,
            )
        };
        let (prefix_chars, suffix_chars) = if single_para {
            let chars = prefix_bounds.len() - 1;
            (chars, chars)
        } else {
            (
                prefix_bounds.len().saturating_sub(1),
                suffix_bounds.len() - 1,
            )
        };
        let style_at = |i: u32| {
            t.spans
                .get(span_at(&t.spans, i))
                .map_or_else(ResolvedTextStyle::default, |s| s.style)
        };
        let is_attachment = |i: u32| t.attachments.iter().any(|a| a.index == i);
        let cap = if single_para {
            (para_end - last_orig_start) as usize
        } else {
            (para_end - last_orig_start + last_para_end - last_para_start) as usize
        };
        let make = |keep: usize| {
            let (pieces, ellipsis_at): (Vec<Piece>, u32) = if single_para {
                if head {
                    (
                        vec![(prefix_bounds[prefix_chars - keep], para_end, 1 + shift)],
                        shift,
                    )
                } else {
                    let front = keep.div_ceil(2);
                    let back = keep - front;
                    let a = prefix_bounds[front] - last_orig_start;
                    (
                        vec![
                            (last_orig_start, prefix_bounds[front], shift),
                            (prefix_bounds[prefix_chars - back], para_end, shift + a + 1),
                        ],
                        shift + a,
                    )
                }
            } else if head {
                (
                    vec![(suffix_bounds[suffix_chars - keep], last_para_end, 1 + shift)],
                    shift,
                )
            } else {
                let mut front = keep.div_ceil(2).min(prefix_chars);
                let mut back = (keep - front).min(suffix_chars);
                let rem = keep - front - back;
                if front < prefix_chars {
                    front += rem;
                } else {
                    back += rem;
                }
                let a = prefix_bounds[front] - last_orig_start;
                (
                    vec![
                        (last_orig_start, prefix_bounds[front], shift),
                        (
                            suffix_bounds[suffix_chars - back],
                            last_para_end,
                            shift + a + 1,
                        ),
                    ],
                    shift + a,
                )
            };
            let mut text = Vec::with_capacity(cap + 1 + shift as usize);
            if shift == 1 {
                text.push(0xFFFC);
            }
            for &(s, e, piece_at) in &pieces {
                if piece_at > text.len() as u32 {
                    text.push(0x2026);
                }
                text.extend_from_slice(&p.text[s as usize..e as usize]);
            }
            let first_cut = from_cut_from(&pieces, ellipsis_at, last_orig_start);
            let ellipsis_style = if !is_attachment(first_cut) {
                style_at(first_cut)
            } else if let Some(i) = pieces
                .iter()
                .flat_map(|&(s, e, _)| s..e)
                .find(|&i| !is_attachment(i))
            {
                style_at(i)
            } else {
                t.paragraph_strut_or_first()
            };
            let ellipsis_box = self.span_box(0, 0, &ellipsis_style);
            let indents: Vec<(u32, IDWriteInlineObject)> = indent_obj
                .map(|obj| vec![(0, obj.clone())])
                .unwrap_or_default();
            let placeholders: Vec<IDWriteInlineObject> = t
                .attachments
                .iter()
                .map(|a| {
                    Placeholder {
                        width: a.width.0,
                        height: a.height.0,
                    }
                    .into()
                })
                .collect();
            let ellipsis_shift = style_at(first_cut).baseline_shift.0;
            let layout = self.build(
                t,
                format,
                &Block {
                    text: &text,
                    pieces: &pieces,
                    ellipsis: Some((ellipsis_at, ellipsis_style)),
                    placeholders: &placeholders,
                    indents: &indents,
                },
                dw.per_span_fallback,
            )?;
            // SAFETY: COM calls on a layout of this thread.
            let fits = unsafe {
                let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                let _ = layout.SetTrimming(
                    &DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_NONE,
                        delimiter: 0,
                        delimiterCount: 0,
                    },
                    None::<&IDWriteInlineObject>,
                );
                let _ = layout.SetMaxWidth(width.map_or(UNBOUNDED_WIDTH, |w| w.max(0.0)));
                let mut m = DWRITE_TEXT_METRICS::default();
                let _ = layout.GetMetrics(&mut m);
                width.is_none_or(|w| m.widthIncludingTrailingWhitespace <= w)
            };
            Some((
                Cut {
                    layout,
                    placeholders,
                    indents,
                    pieces,
                    text,
                    origin: last_orig_start,
                    ellipsis: Some((ellipsis_at, ellipsis_shift)),
                },
                ellipsis_box,
                fits,
            ))
        };
        let max_keep = if single_para {
            prefix_chars.saturating_sub(1)
        } else if head {
            suffix_chars
        } else {
            prefix_chars + suffix_chars
        };
        if width.is_none() {
            return make(max_keep)
                .map(|(cut, ellipsis_box, _)| LastLineCut::Last(cut, ellipsis_box));
        }
        // The most clusters that fit with the ellipsis.
        let (mut lo, mut hi) = (0usize, max_keep);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            match make(mid) {
                Some((_, _, true)) => lo = mid,
                _ => hi = mid - 1,
            }
        }
        make(lo).map(|(cut, ellipsis_box, _)| LastLineCut::Last(cut, ellipsis_box))
    }

    fn layout_inner(&self, p: &Prepared, size: Size<Points>, policy: ReleasePolicy) -> TextLayout {
        let Some(grown) = &p.grown else {
            return TextLayout(Arc::new(self.lay_out(p, size, policy, (0, 0.0))));
        };
        let mut out = WinLayout::default();
        let at = self.lay_out_pieces(grown, size.width.0, &mut out);
        out.append(&self.lay_out(p, size, policy, at));
        TextLayout(Arc::new(out))
    }

    /// A copy of a single-direction chunk configured to stop at `max_lines`
    /// while keeping `parent_max_lines` on `attributed` so single-line
    /// `NO_WRAP` trimming matches the whole text rather than turning on for
    /// a remaining-line budget of 1 inside a multi-line text.
    fn capped_chunk(cp: &Prepared, max_lines: u32, parent_max_lines: u32) -> Prepared {
        let mut attributed = (*cp.attributed).clone();
        attributed.max_lines = parent_max_lines;
        let ellipsis = parent_max_lines > 0 && attributed.ellipsize != EllipsizeMode::Clip;
        Prepared {
            text: cp.text.clone(),
            indented: cp.indented.clone(),
            rtl: cp.rtl,
            paragraphs: cp.paragraphs,
            ellipsis,
            transient: PreparedTransient::new(),
            pending_measure_width: Cell::new(None),
            last_layout_key: Cell::new(None),
            spans: cp.spans.clone(),
            base: cp.base,
            strut: cp.strut,
            attachments: cp.attachments.clone(),
            no_wrap: cp.no_wrap,
            max_lines,
            cut: false,
            attributed: Box::new(attributed),
            base_size: cp.base_size,
            grown: None,
            bidi: None,
        }
    }

    fn lay_out_bidi(
        &self,
        p: &Prepared,
        chunks: &[BidiChunk],
        size: Size<Points>,
        policy: ReleasePolicy,
        from: (u32, f32),
    ) -> WinLayout {
        let mut out = WinLayout::default();
        let mut remaining = if p.max_lines == 0 {
            usize::MAX
        } else {
            p.max_lines as usize
        };
        let mut y = from.1;
        for (k, chunk) in chunks.iter().enumerate() {
            let is_last = k + 1 == chunks.len();
            let cp = &chunk.prepared;
            let needs_cap = if remaining == usize::MAX {
                false
            } else {
                if !self.ensure_dwrite(cp) {
                    out.attachments
                        .resize(out.attachments.len() + cp.attachments.len(), None);
                    continue;
                }
                let dwrite = cp.transient.dwrite.borrow();
                let Some(dw) = dwrite.as_ref() else {
                    out.attachments
                        .resize(out.attachments.len() + cp.attachments.len(), None);
                    continue;
                };
                let shown = self.configure_layout(cp, &dw.layout, Some(size.width.0));
                // Non-final chunks end in a paragraph break, so DirectWrite
                // appends a trailing empty line that belongs to the next chunk.
                let real_lines = shown.saturating_sub(usize::from(!is_last));
                real_lines > remaining || (real_lines == remaining && !is_last)
            };
            let chunk_from = (from.0 + chunk.start, y);
            if needs_cap {
                if matches!(policy, ReleasePolicy::Adaptive) {
                    cp.transient.release();
                }
                let capped = Self::capped_chunk(cp, remaining as u32, p.max_lines);
                let laid = self.lay_out(&capped, size, ReleasePolicy::Adaptive, chunk_from);
                out.append(&laid);
                out.attachments.resize(p.attachments.len(), None);
                break;
            }
            let mut laid = self.lay_out(cp, size, policy, chunk_from);
            if !is_last {
                let Some(last) = laid.lines.pop() else {
                    out.attachments
                        .resize(out.attachments.len() + cp.attachments.len(), None);
                    continue;
                };
                y = last.info.y.0;
            }
            let count = laid.lines.len();
            out.append(&laid);
            if remaining != usize::MAX {
                remaining = remaining.saturating_sub(count);
                if remaining == 0 {
                    out.attachments.resize(p.attachments.len(), None);
                    break;
                }
            }
        }
        out
    }

    /// `p` laid out at `size`, its offsets and y starting from `from` (a
    /// grown text's pieces and tail start where those before them end).
    fn lay_out(
        &self,
        p: &Prepared,
        size: Size<Points>,
        policy: ReleasePolicy,
        from: (u32, f32),
    ) -> WinLayout {
        if let Some(chunks) = &p.bidi {
            return self.lay_out_bidi(p, chunks, size, policy, from);
        }
        if !self.ensure_dwrite(p) {
            return WinLayout::default();
        }
        let out = {
            let dwrite = p.transient.dwrite.borrow();
            let Some(dw) = dwrite.as_ref() else {
                return WinLayout::default();
            };
            let layout = &dw.layout;
            let shown = self.configure_layout(p, layout, Some(size.width.0));
            let (total, metrics) = {
                let lines = p.transient.lines.borrow();
                (lines.len(), lines[..shown].to_vec())
            };
            let cut = if p.cut {
                needs_cut(&metrics, total)
                    .then(|| self.cut_last(p, dw, &metrics, Some(size.width.0), true))
                    .flatten()
            } else if Self::ends_paragraph(p, dw.ellipsis_width, shown) {
                // DirectWrite (as Pango) only trims a line its paragraph goes
                // on past: one that ends a paragraph gets the ellipsis instead
                // of the line break.
                let laid_end = metrics.iter().map(|l| l.length).sum::<u32>()
                    - metrics.last().map_or(0, |l| l.newlineLength);
                self.paragraph_cut(p, dw, p.orig(laid_end), size.width.0, shown)
                    .map(|c| LastLineCut::Whole(Some(c)))
            } else {
                None
            };
            // The lines stacked from their spans, and their ranges in the
            // original text.
            let mut tops = Vec::with_capacity(shown);
            let mut origins = Vec::with_capacity(shown);
            let mut y = from.1;
            let mut start = 0;
            let prefix_len = match &cut {
                Some(LastLineCut::Last(..)) => shown - 1,
                _ => shown,
            };
            for l in &metrics[..prefix_len] {
                let end = start + l.length;
                // The line's range in the original text: its layout offsets
                // leave out the margins a cut may have removed.
                let (a, d) = Self::line_box(p, p.orig(start), p.orig(end));
                // A line ends before its line break, as Pango's.
                tops.push((start, end - l.newlineLength, y, a, d));
                origins.push((
                    p.orig(start) + from.0,
                    p.orig(end - l.newlineLength) + from.0,
                ));
                y += a + d;
                start = end;
            }
            if let Some(LastLineCut::Last(c, ellipsis_box)) = &cut {
                let (a, d) = Self::cut_line_box(p, &c.pieces, *ellipsis_box);
                tops.push((0, c.text.len() as u32, y, a, d));
                origins.push((c.origin + from.0, p.text.len() as u32 + from.0));
            }
            struct Pass<'a> {
                layout: &'a IDWriteTextLayout,
                placeholders: &'a [IDWriteInlineObject],
                indents: &'a [(u32, IDWriteInlineObject)],
                text: &'a [u16],
                drawn_map: std::borrow::Cow<'a, [u32]>,
                fixed_line: Option<usize>,
                max_line: usize,
                strip_trim_space: bool,
                /// The cut's synthetic ellipsis offset and baseline shift.
                ellipsis: Option<(u32, f32)>,
            }
            let mut passes: Vec<Pass<'_>> = Vec::with_capacity(2);
            match &cut {
                Some(LastLineCut::Whole(Some(c))) => {
                    passes.push(Pass {
                        layout: &c.layout,
                        placeholders: &c.placeholders,
                        indents: &c.indents,
                        text: &c.text,
                        drawn_map: offset_map_from(&c.pieces, c.text.len(), c.origin).into(),
                        fixed_line: None,
                        max_line: shown,
                        strip_trim_space: false,
                        ellipsis: c.ellipsis,
                    });
                }
                Some(LastLineCut::Last(c, _)) => {
                    if prefix_len > 0 {
                        passes.push(Pass {
                            layout,
                            placeholders: &dw.placeholders,
                            indents: &dw.indents,
                            text: p.laid(),
                            drawn_map: p.indented.map.as_slice().into(),
                            fixed_line: None,
                            max_line: prefix_len,
                            strip_trim_space: true,
                            ellipsis: None,
                        });
                    }
                    passes.push(Pass {
                        layout: &c.layout,
                        placeholders: &c.placeholders,
                        indents: &c.indents,
                        text: &c.text,
                        drawn_map: offset_map_from(&c.pieces, c.text.len(), c.origin).into(),
                        fixed_line: Some(prefix_len),
                        max_line: shown,
                        strip_trim_space: false,
                        ellipsis: c.ellipsis,
                    });
                }
                None | Some(LastLineCut::Whole(None)) => {
                    passes.push(Pass {
                        layout,
                        placeholders: &dw.placeholders,
                        indents: &dw.indents,
                        text: p.laid(),
                        drawn_map: p.indented.map.as_slice().into(),
                        fixed_line: None,
                        max_line: shown,
                        strip_trim_space: true,
                        ellipsis: None,
                    });
                }
            }
            let mut runs: Vec<(usize, Run, Ink)> = Vec::new();
            let mut out = WinLayout {
                attachments: vec![None; p.attachments.len()],
                ..WinLayout::default()
            };
            let mut objects = vec![None; p.attachments.len()];
            let mut ends_buf = Vec::new();
            for pass in &passes {
                let mut recording = Self::record(pass.layout, pass.placeholders, pass.indents);
                let drawn_orig =
                    |laid: u32| pass.drawn_map.get(laid as usize).copied().unwrap_or(laid);
                // Where each line's trailing whitespace and line break start, in
                // the drawn layout's text (a cut one has its own).
                ends_buf.clear();
                line_metrics(pass.layout, &mut ends_buf);
                let mut at = 0;
                let ends: Vec<(u32, u32)> = ends_buf
                    .iter()
                    .map(|l| {
                        at += l.length;
                        (at - l.trailingWhitespaceLength, at - l.newlineLength)
                    })
                    .collect();
                let line_of = |dwrite_baseline: f32| {
                    pass.fixed_line.unwrap_or_else(|| {
                        ((dwrite_baseline - PITCH_BASELINE) / PITCH)
                            .round()
                            .max(0.0) as usize
                    })
                };
                // DirectWrite's character trimming on an unwrapped line can end
                // right after a space ("Cache layer …"). Strip trailing whitespace
                // before any trimming sign and close the gap in line alignment.
                if pass.strip_trim_space && recording.runs.iter().any(|r| r.sign) {
                    let align = match p.attributed.align {
                        TextAlign::Auto if p.attributed.rtl || p.rtl => 1.0f32,
                        TextAlign::Justify if p.rtl => 1.0,
                        TextAlign::Auto | TextAlign::Left | TextAlign::Justify => 0.0,
                        TextAlign::Center => 0.5,
                        TextAlign::Right => 1.0,
                    };
                    for line_idx in 0..pass.max_line {
                        if !recording
                            .runs
                            .iter()
                            .any(|r| r.sign && line_of(r.y) == line_idx)
                        {
                            continue;
                        }
                        let last_attachment_index = recording
                            .objects
                            .iter()
                            .filter_map(|&(n, _, oy)| {
                                let a = p.attachments.get(n)?;
                                (line_of(oy + a.height) == line_idx).then_some(a.index)
                            })
                            .max();
                        let mut non_sign: Vec<usize> = recording
                            .runs
                            .iter()
                            .enumerate()
                            .filter_map(|(i, r)| {
                                (!r.sign && line_of(r.y) == line_idx && !r.indices.is_empty())
                                    .then_some(i)
                            })
                            .collect();
                        non_sign.sort_by_key(|&i| {
                            recording.runs[i].indices.iter().copied().max().unwrap_or(0)
                        });
                        let mut removed = 0.0f32;
                        let mut cut_at: Option<u32> = None;
                        for &run_idx in non_sign.iter().rev() {
                            let raw = &mut recording.runs[run_idx];
                            let mut keep = raw.indices.len();
                            while keep > 0 {
                                let idx = raw.indices[keep - 1];
                                if last_attachment_index.is_some_and(|a| p.orig(idx) <= a) {
                                    break;
                                }
                                if !is_trim_space(pass.text.get(idx as usize)) {
                                    break;
                                }
                                removed += raw.advances[keep - 1];
                                cut_at = Some(idx);
                                keep -= 1;
                            }
                            if keep < raw.indices.len() {
                                raw.glyphs.truncate(keep);
                                raw.advances.truncate(keep);
                                raw.offsets.truncate(keep);
                                raw.indices.truncate(keep);
                            }
                            if keep > 0 {
                                break;
                            }
                        }
                        if removed > 0.0 {
                            let (non_sign_shift, sign_shift) = if p.rtl {
                                (-removed * (1.0 - align), removed * align)
                            } else {
                                (removed * align, -removed * (1.0 - align))
                            };
                            for raw in &mut recording.runs {
                                if line_of(raw.y) != line_idx {
                                    continue;
                                }
                                if raw.sign {
                                    raw.x += sign_shift;
                                    if let Some(at) = cut_at {
                                        raw.indices.fill(at);
                                    }
                                } else {
                                    raw.x += non_sign_shift;
                                }
                            }
                            for &mut (n, ref mut ox, oy) in &mut recording.objects {
                                if let Some(a) = p.attachments.get(n)
                                    && line_of(oy + a.height) == line_idx
                                {
                                    *ox += non_sign_shift;
                                }
                            }
                        }
                    }
                    recording.runs.retain(|r| !r.glyphs.is_empty());
                }
                // Runs by line, with the extent of their glyphs that are not
                // trailing whitespace.
                let has_vs_text = pass.text.contains(&VS_TEXT);
                let has_shift = p.spans.iter().any(|s| s.baseline_shift != 0.0);
                for mut raw in recording.runs {
                    let line = line_of(raw.y);
                    if line >= pass.max_line {
                        continue;
                    }
                    let Some(&(_, _, top, ascent, _)) = tops.get(line) else {
                        continue;
                    };
                    let end_idx = if pass.fixed_line.is_some() { 0 } else { line };
                    let (blank, newline) =
                        ends.get(end_idx).copied().unwrap_or((u32::MAX, u32::MAX));
                    if !raw.sign {
                        // Line breaks have glyphs too, at the end in text order.
                        let keep = raw
                            .indices
                            .iter()
                            .rposition(|&i| i < newline && !is_break(pass.text.get(i as usize)))
                            .map_or(0, |k| k + 1);
                        if keep == 0 {
                            continue;
                        }
                        raw.glyphs.truncate(keep);
                        raw.advances.truncate(keep);
                        raw.offsets.truncate(keep);
                        raw.indices.truncate(keep);
                    }
                    let font = self.font_info(&raw.face, raw.size);
                    let shift_at = |laid_idx: u32| {
                        if !has_shift || raw.sign {
                            return 0.0;
                        }
                        if let Some((at, shift)) = pass.ellipsis
                            && laid_idx == at
                        {
                            return shift;
                        }
                        span_shift(&p.spans, drawn_orig(laid_idx))
                    };
                    let split_vs15 = font.color
                        && has_vs_text
                        && raw
                            .indices
                            .iter()
                            .any(|&idx| cluster_has_vs15(pass.text, idx));
                    let first_shift = raw.indices.first().map_or(0.0, |&idx| shift_at(idx));
                    let needs_shift_split = has_shift
                        && !raw.sign
                        && raw
                            .indices
                            .iter()
                            .skip(1)
                            .any(|&idx| shift_at(idx).to_bits() != first_shift.to_bits());
                    if split_vs15 || needs_shift_split {
                        // Split runs when either `U+FE0E` suppresses COLR color
                        // layers for a cluster or adjacent spans carry different
                        // `baseline_shift` values.
                        let rtl = raw.bidi % 2 == 1;
                        let n = raw.glyphs.len();
                        let mut pen = 0.0f32;
                        let mut i = 0;
                        while i < n {
                            let vs15 = split_vs15 && cluster_has_vs15(pass.text, raw.indices[i]);
                            let shift = shift_at(raw.indices[i]);
                            let mut j = i + 1;
                            while j < n
                                && (split_vs15 && cluster_has_vs15(pass.text, raw.indices[j]))
                                    == vs15
                                && shift_at(raw.indices[j]).to_bits() == shift.to_bits()
                            {
                                j += 1;
                            }
                            let sub_x = if rtl { raw.x - pen } else { raw.x + pen };
                            let mut sub_pen = 0.0f32;
                            let mut ink: Option<(f32, f32)> = None;
                            for (&w, &idx) in raw.advances[i..j].iter().zip(&raw.indices[i..j]) {
                                let gx = if rtl {
                                    sub_x - sub_pen - w
                                } else {
                                    sub_x + sub_pen
                                };
                                sub_pen += w;
                                if raw.sign || idx < blank {
                                    ink =
                                        Some(ink.map_or((gx, gx + w), |(a, b)| {
                                            (a.min(gx), b.max(gx + w))
                                        }));
                                }
                            }
                            pen += sub_pen;
                            let layers = if font.color && !vs15 {
                                self.color_layers_slice(&raw, i..j)
                            } else {
                                None
                            };
                            let indices: Box<[u32]> = if pass.drawn_map.is_empty() && from.0 == 0 {
                                raw.indices[i..j].into()
                            } else {
                                raw.indices[i..j]
                                    .iter()
                                    .map(|&idx| drawn_orig(idx) + from.0)
                                    .collect()
                            };
                            runs.push((
                                line,
                                Run {
                                    font: font.clone(),
                                    x: sub_x,
                                    baseline: top + ascent - shift,
                                    bidi: raw.bidi,
                                    glyphs: raw.glyphs[i..j].into(),
                                    advances: raw.advances[i..j].into(),
                                    offsets: raw.offsets[i..j].into(),
                                    indices,
                                    layers,
                                    sign: raw.sign,
                                },
                                ink,
                            ));
                            i = j;
                        }
                        continue;
                    }
                    let layers = if font.color {
                        self.color_layers_slice(&raw, 0..raw.glyphs.len())
                    } else {
                        None
                    };
                    let ink = {
                        let rtl = raw.bidi % 2 == 1;
                        let mut pen = 0.0;
                        let mut ink: Option<(f32, f32)> = None;
                        for (&w, &i) in raw.advances.iter().zip(&raw.indices) {
                            let x = if rtl { raw.x - pen - w } else { raw.x + pen };
                            pen += w;
                            if raw.sign || i < blank {
                                ink =
                                    Some(ink.map_or((x, x + w), |(a, b)| (a.min(x), b.max(x + w))));
                            }
                        }
                        ink
                    };
                    let indices: Box<[u32]> = if pass.drawn_map.is_empty() && from.0 == 0 {
                        raw.indices.into()
                    } else {
                        raw.indices
                            .iter()
                            .map(|&i| drawn_orig(i) + from.0)
                            .collect()
                    };
                    runs.push((
                        line,
                        Run {
                            font,
                            x: raw.x,
                            baseline: top + ascent - first_shift,
                            bidi: raw.bidi,
                            glyphs: raw.glyphs.into(),
                            advances: raw.advances.into(),
                            offsets: raw.offsets.into(),
                            indices,
                            layers,
                            sign: raw.sign,
                        },
                        ink,
                    ));
                }
                for &(n, x, oy) in &recording.objects {
                    let Some(a) = p.attachments.get(n) else {
                        continue;
                    };
                    // The placeholder stands on DirectWrite's baseline (its
                    // `GetMetrics`); the lines are stacked from their boxes.
                    let line = line_of(oy + a.height);
                    if line >= pass.max_line {
                        continue;
                    }
                    if let Some(&(_, _, top, ascent, _)) = tops.get(line) {
                        out.attachments[n] = Some((x, top + ascent - a.top));
                        out.inline.push(Inline {
                            index: a.index + from.0,
                            x,
                            width: a.width,
                        });
                        objects[n] = Some((line, x));
                    }
                }
            }
            runs.sort_by_key(|(line, _, _)| *line);
            let mut runs = runs.into_iter().peekable();
            for (k, (&(start, _end, top, ascent, descent), &(source, source_end))) in
                tops.iter().zip(&origins).enumerate()
            {
                let first = out.runs.len();
                let mut left = f32::INFINITY;
                let mut right = f32::NEG_INFINITY;
                let mut em = 0.0f32;
                let mut cap_x = None;
                let mut min_stop = u32::MAX;
                let mut max_stop = 0u32;
                let mut has_stop = false;
                let mut ink_top = top;
                let mut ink_bottom = top + ascent + descent;
                while let Some((_, run, ink)) = runs.next_if(|(line, _, _)| *line == k) {
                    if let Some((a, b)) = ink {
                        left = left.min(a);
                        right = right.max(b);
                    }
                    if run.font.size > em {
                        em = run.font.size;
                        cap_x = Some(run.font.cap_x);
                    }
                    if !run.sign {
                        for &idx in run.indices.iter() {
                            min_stop = min_stop.min(idx);
                            max_stop = max_stop.max(idx);
                            has_stop = true;
                        }
                    }
                    let (ext_a, ext_d) = run.font.extents;
                    let (mut max_up, mut max_down) = (0.0f32, 0.0f32);
                    for offset in run.offsets.iter() {
                        if offset.ascenderOffset > 0.0 {
                            max_up = max_up.max(offset.ascenderOffset);
                        } else if offset.ascenderOffset < 0.0 {
                            max_down = max_down.max(-offset.ascenderOffset);
                        }
                    }
                    ink_top = ink_top.min(run.baseline - ext_a - max_up);
                    ink_bottom = ink_bottom.max(run.baseline + ext_d + max_down);
                    if run.layers.is_some() {
                        ink_top = ink_top.min(run.baseline - 2.0 * run.font.size);
                        ink_bottom = ink_bottom.max(run.baseline + 2.0 * run.font.size);
                    }
                    out.runs.push(Arc::new(run));
                }
                for (i, o) in objects.iter().enumerate() {
                    if let Some((line, x)) = o
                        && *line == k
                        && let Some(a) = p.attachments.get(i)
                    {
                        let idx = a.index + from.0;
                        min_stop = min_stop.min(idx);
                        max_stop = max_stop.max(idx);
                        has_stop = true;
                        left = left.min(*x);
                        right = right.max(*x + a.width);
                    }
                }
                if left > right {
                    let hit_layout = match &cut {
                        Some(LastLineCut::Whole(Some(c))) => &c.layout,
                        Some(LastLineCut::Last(c, _)) if k + 1 == shown => &c.layout,
                        _ => layout,
                    };
                    let (mut px, mut py) = (0.0, 0.0);
                    let mut m = DWRITE_HIT_TEST_METRICS::default();
                    // SAFETY: a COM call with local out values.
                    let _ = unsafe {
                        hit_layout.HitTestTextPosition(start, false, &mut px, &mut py, &mut m)
                    };
                    (left, right) = (px, px);
                }
                let (cap_height, x_height) =
                    cap_x.unwrap_or((p.base_size * CAP_HEIGHT, p.base_size * X_HEIGHT));
                let stop_range = if has_stop {
                    min_stop..max_stop.saturating_add(1)
                } else {
                    0..0
                };
                out.lines.push(Line {
                    info: TextLine {
                        text: String::new(),
                        start: source,
                        end: source_end,
                        x: Points(left),
                        y: Points(top),
                        width: Points(right - left),
                        height: Points(ascent + descent),
                        ascender: Points(ascent),
                        descender: Points(descent),
                        cap_height: Points(cap_height),
                        x_height: Points(x_height),
                    },
                    runs: first..out.runs.len(),
                    stop_range,
                    ink_y: (ink_top, ink_bottom),
                    max_em: em,
                });
            }
            out
        };
        match policy {
            ReleasePolicy::Keep => {}
            ReleasePolicy::Adaptive => {
                let key = (width_bits(size.width.0), p.pending_measure_width.get());
                let prev = p.last_layout_key.replace(Some(key));
                if prev.is_some_and(|old| old != key) {
                    // Either the laid-out width or the container's measure
                    // constraint changed since the previous layout (live window
                    // resize or split-view drag): retain DirectWrite state in
                    // the bounded hot-reflow cache so subsequent drag frames
                    // reuse the COM layout without rebuilding it. The touch
                    // stamps the pinned test clock when one is set, so the
                    // bounded-cache test stays deterministic.
                    let now = self.hot_reflow_clock.get().unwrap_or_else(Instant::now);
                    self.hot_reflow.borrow_mut().touch(&p.transient, now);
                } else {
                    // Initial static layout or same-width re-layout: glyph runs
                    // and line metrics are now in `WinLayout`, so drop COM
                    // state immediately and sweep any idle hot-reflow entries.
                    p.transient.release();
                    self.sweep_hot_reflow();
                }
            }
        }
        out
    }
}

impl Default for DWriteTextEngine {
    /// An engine whose default family is the system's UI font, as a
    /// surface's.
    fn default() -> Self {
        DWriteTextEngine::new(ui_family())
    }
}

impl DWriteTextEngine {
    /// The text as `prepare`, with the first line of every paragraph
    /// `indent` in from its leading edge (`textIndent`).
    fn prepare_options(
        &self,
        t: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        indent: Option<Points>,
    ) -> Prepared {
        self.prepare_grown(t, alignments, indent)
            .unwrap_or_else(|| self.prepare_alone(t, alignments, indent))
    }

    /// The text as [`Self::prepare_options`], typeset as one.
    fn prepare_alone(
        &self,
        t: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        indent: Option<Points>,
    ) -> Prepared {
        self.prepare_single(t, alignments, 0, indent)
    }

    /// Like [`Self::prepare_alone`], resolving attachment alignments at
    /// `alignment_base + a.index` so sliced bidi chunks preserve
    /// `AttachmentAlignments::shift`.
    fn prepare_single(
        &self,
        t: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        alignment_base: u32,
        indent: Option<Points>,
    ) -> Prepared {
        let text: Vec<u16> = t.text.encode_utf16().collect();
        let (rtl, bidi) = match t.writing_direction {
            Some(rtl) => (rtl, None),
            None => {
                let chunks = direction_chunks(&text, t.rtl);
                if chunks.len() <= 1 {
                    (chunks.first().map_or(t.rtl, |c| c.2), None)
                } else {
                    let first_rtl = chunks[0].2;
                    let chunks = chunks
                        .into_iter()
                        .map(|(start, end, chunk_rtl)| {
                            let (chunk_text, _) =
                                slice_text(t, &text, alignments, Some(chunk_rtl), (start, end));
                            let chunk_text = AttributedText {
                                max_lines: 0,
                                ..chunk_text
                            };
                            BidiChunk {
                                start,
                                rtl: chunk_rtl,
                                prepared: self.prepare_single(
                                    &chunk_text,
                                    alignments,
                                    alignment_base + start,
                                    indent,
                                ),
                            }
                        })
                        .collect();
                    (first_rtl, Some(chunks))
                }
            }
        };
        let spans: Vec<SpanBox> = t
            .spans
            .iter()
            .map(|s| {
                let m = self.face(&s.style).metrics;
                let size = s.style.font_size.0;
                SpanBox {
                    start: s.start,
                    end: s.end,
                    ascent: m.ascent * size,
                    descent: m.descent * size,
                    line_height: s.style.line_height.0,
                    baseline_shift: s.style.baseline_shift.0,
                }
            })
            .collect();
        let root_strut = t.paragraph_strut_or_first();
        let base = {
            let m = self.face(&root_strut).metrics;
            let size = root_strut.font_size.0;
            let (ascent, descent) = (m.ascent * size, m.descent * size);
            if root_strut.line_height.0 > 0.0 {
                let half = (root_strut.line_height.0 - ascent - descent) / 2.0;
                (ascent + half, descent + half)
            } else {
                (ascent, descent)
            }
        };
        let strut = (root_strut.line_height.0 > 0.0).then_some(base);
        let len = text.len() as u32;
        // `textIndent`: a leading margin before every non-empty paragraph,
        // which DirectWrite breaks and justifies the first line within.
        let indent = indent.map_or(0.0, |indent| indent.0);
        let margin = indent > 0.0 && !text.is_empty();
        let indented = if margin && bidi.is_none() {
            indented(&text, indent)
        } else {
            Indented::plain(len)
        };
        let paragraphs = t.text.contains(['\n', '\r', '\u{2029}']);
        let ellipsis = t.max_lines > 0 && t.ellipsize != EllipsizeMode::Clip;
        let cut =
            matches!(t.ellipsize, EllipsizeMode::Head | EllipsizeMode::Middle) && t.max_lines > 0;
        self.sweep_hot_reflow();
        Prepared {
            text,
            indented,
            rtl,
            paragraphs,
            ellipsis,
            transient: PreparedTransient::new(),
            pending_measure_width: Cell::new(None),
            last_layout_key: Cell::new(None),
            spans,
            base,
            strut,
            attachments: t
                .attachments
                .iter()
                .map(|a| {
                    let orig = nsh_core::TextAttachment {
                        index: a.index + alignment_base,
                        ..*a
                    };
                    let font = if alignments.get(orig.index) == nsh_core::VerticalAlign::Baseline {
                        nsh_core::FontExtent::default()
                    } else {
                        let style = t
                            .span_at(a.index)
                            .map_or_else(Default::default, |s| s.style);
                        let m = self.face(&style).metrics;
                        let size = style.font_size.0;
                        nsh_core::FontExtent::new(
                            Points(m.ascent * size),
                            Points(m.descent * size),
                            Points(m.x * size),
                        )
                    };
                    let (up, down) = alignments.extent(&orig, font);
                    AttachmentBox {
                        index: a.index,
                        width: a.width.0,
                        height: a.height.0,
                        top: alignments.ascent(&orig, font).0,
                        up: up.0,
                        down: down.0,
                    }
                })
                .collect(),
            no_wrap: t.no_wrap,
            max_lines: t.max_lines,
            cut,
            attributed: Box::new(t.clone()),
            base_size: root_strut.font_size.0,
            grown: None,
            bidi,
        }
    }

    fn measure_bidi(
        &self,
        p: &Prepared,
        chunks: &[BidiChunk],
        max_width: Option<f32>,
        mut height: f32,
        mut width_acc: grown::PiecesWidth,
    ) -> Size<Points> {
        let mut remaining = if p.max_lines == 0 {
            usize::MAX
        } else {
            p.max_lines as usize
        };
        for (k, chunk) in chunks.iter().enumerate() {
            let is_last = k + 1 == chunks.len();
            let cp = &chunk.prepared;
            cp.pending_measure_width.set(max_width.map(width_bits));
            if !self.ensure_dwrite(cp) {
                continue;
            }
            let measured = {
                let dwrite = cp.transient.dwrite.borrow();
                let Some(dw) = dwrite.as_ref() else {
                    continue;
                };
                let shown = self.configure_layout(cp, &dw.layout, max_width);
                let real_lines = shown.saturating_sub(usize::from(!is_last));
                if real_lines > remaining || (real_lines == remaining && !is_last) {
                    None
                } else {
                    let lines = cp.transient.lines.borrow();
                    for h in Self::line_heights(cp, &lines[..real_lines]) {
                        height += h;
                    }
                    let m = Self::metrics(&dw.layout);
                    Some((
                        real_lines,
                        (m.left, m.left + m.widthIncludingTrailingWhitespace),
                        m.widthIncludingTrailingWhitespace,
                    ))
                }
            };
            if let Some((real_lines, extent, w)) = measured {
                width_acc.push(chunk.rtl, extent, w);
                if remaining != usize::MAX {
                    remaining -= real_lines;
                    if remaining == 0 {
                        break;
                    }
                }
            } else {
                let capped = Self::capped_chunk(cp, remaining as u32, p.max_lines);
                let size = self.measure_exact(&capped, max_width.map(Points));
                height += size.height.0;
                width_acc.push_width(size.width.0);
                break;
            }
        }
        let mut width = width_acc.finish();
        if let Some(max) = max_width
            && !p.no_wrap
        {
            width = width.min(max.max(0.0));
        }
        Size::new(Points(width), Points(height))
    }

    fn measure_exact(&self, p: &Prepared, max_width: Option<Points>) -> Size<Points> {
        let max_width = max_width.map(|m| m.0);
        p.pending_measure_width.set(max_width.map(width_bits));
        // A grown text's lines stack on from its pieces', as when typeset whole.
        let mut height = 0.0;
        let pieces = p
            .grown
            .as_ref()
            .map(|grown| self.measure_pieces(grown, max_width, &mut height));
        if let Some(chunks) = &p.bidi {
            return self.measure_bidi(p, chunks, max_width, height, pieces.unwrap_or_default());
        }
        if !self.ensure_dwrite(p) {
            return Size::new(px(0.0), px(0.0));
        }
        let dwrite = p.transient.dwrite.borrow();
        let Some(dw) = dwrite.as_ref() else {
            return Size::new(px(0.0), px(0.0));
        };
        let layout = &dw.layout;
        let shown = self.configure_layout(p, layout, max_width);
        let (total, last_cut) = {
            let lines = p.transient.lines.borrow();
            let shown_metrics = &lines[..shown];
            let total = lines.len();
            let last_cut = if p.cut && needs_cut(shown_metrics, total) {
                self.cut_last(p, dw, shown_metrics, max_width, false)
            } else {
                None
            };
            match &last_cut {
                Some(LastLineCut::Last(cut, ellipsis_box)) => {
                    for h in Self::line_heights(p, &shown_metrics[..shown - 1]) {
                        height += h;
                    }
                    let (a, d) = Self::cut_line_box(p, &cut.pieces, *ellipsis_box);
                    height += a + d;
                }
                _ => {
                    for h in Self::line_heights(p, shown_metrics) {
                        height += h;
                    }
                }
            }
            (total, last_cut)
        };
        let mut width = match &last_cut {
            Some(LastLineCut::Last(cut, _)) => {
                let prefix = if shown > 1 {
                    Self::lines_width(p, layout, shown - 1, 0.0)
                } else {
                    0.0
                };
                prefix.max(Self::metrics(&cut.layout).widthIncludingTrailingWhitespace)
            }
            Some(LastLineCut::Whole(_)) => Self::lines_width(p, layout, shown, dw.ellipsis_width),
            None if shown < total => {
                let extra = if Self::ends_paragraph(p, dw.ellipsis_width, shown) {
                    dw.ellipsis_width
                } else {
                    0.0
                };
                Self::lines_width(p, layout, shown, extra)
            }
            None => {
                let m = Self::metrics(layout);
                // DirectWrite's width spans all lines, trailing whitespace as aligned.
                match pieces {
                    Some(mut acc) => {
                        acc.push(
                            p.rtl,
                            (m.left, m.left + m.widthIncludingTrailingWhitespace),
                            m.widthIncludingTrailingWhitespace,
                        );
                        acc.finish()
                    }
                    None => m.widthIncludingTrailingWhitespace,
                }
            }
        };
        if let Some(max) = max_width
            && !p.no_wrap
        {
            width = width.min(max.max(0.0));
        }
        Size::new(Points(width), Points(height))
    }
}

impl TextEngine for DWriteTextEngine {
    type Prepared = Prepared;

    fn supports_input_font_features(&self) -> bool {
        // Native RichEdit inputs do not apply explicit OpenType features or
        // variable font axes.
        false
    }

    fn draws_colors_from_text(&self) -> bool {
        // Colors and decorations are read from the drawn text's spans.
        true
    }

    fn prepare(&self, t: &AttributedText) -> Prepared {
        self.prepare_options(t, &nsh_core::AttachmentAlignments::default(), None)
    }

    fn prepare_aligned(
        &self,
        t: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> Prepared {
        self.prepare_options(t, alignments, None)
    }

    fn prepare_with(
        &self,
        t: &AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        options: &nsh_core::TextOptions,
    ) -> Prepared {
        self.prepare_options(t, alignments, options.indent)
    }

    fn measure(&self, p: &Prepared, max_width: Option<Points>) -> Size<Points> {
        let size = self.measure_exact(p, max_width);
        // The width rounds up so a measured width never wraps the text when
        // laid out at it. The height stays exact: a fractional line height
        // (22.75) must stack like a View of that height, and layout snaps the
        // final edges to device pixels (rounding up per label accumulated
        // 0.25 pt per line, #4717).
        Size::new(Points(size.width.0.ceil()), size.height)
    }

    fn measure_advance(&self, p: &Prepared) -> Points {
        self.measure_exact(p, None).width
    }

    fn first_baseline(&self, p: &Prepared, width: Points) -> Option<Points> {
        // Typeset at the size it measures `width` wide, as the text is laid
        // out: the baseline of its first line (a run's is the same `top +
        // ascent`; the line, as a line of only a break or an attachment has
        // no runs). Keep DirectWrite state alive for the subsequent `layout`.
        let measured = self.measure(p, Some(width));
        let layout = self.layout_inner(p, measured, ReleasePolicy::Keep);
        let layout = layout.downcast::<WinLayout>()?;
        let first = &layout.lines.first()?.info;
        Some(first.y + first.ascender)
    }

    fn layout(&self, p: &Prepared, size: Size<Points>) -> TextLayout {
        self.layout_inner(p, size, ReleasePolicy::Adaptive)
    }

    fn lines(&self, layout: &TextLayout) -> Vec<TextLine> {
        layout.downcast::<WinLayout>().map_or_else(Vec::new, |l| {
            l.lines.iter().map(|l| l.info.clone()).collect()
        })
    }

    fn attachments(&self, layout: &TextLayout) -> Vec<Option<nsh_core::Point<Points>>> {
        layout.downcast::<WinLayout>().map_or_else(Vec::new, |l| {
            l.attachments
                .iter()
                .map(|a| a.map(|(x, y)| nsh_core::geometry::point(Points(x), Points(y))))
                .collect()
        })
    }

    fn hit_test(&self, layout: &TextLayout, point: nsh_core::Point<Points>) -> TextPosition {
        layout
            .downcast::<WinLayout>()
            .map_or_else(TextPosition::default, |l| l.hit_test(point.x.0, point.y.0))
    }

    fn caret_rect(&self, layout: &TextLayout, position: TextPosition) -> Option<Bounds<Points>> {
        layout.downcast::<WinLayout>()?.caret_rect(position)
    }

    fn range_rects(
        &self,
        layout: &TextLayout,
        range: std::ops::Range<u32>,
        out: &mut Vec<Bounds<Points>>,
    ) {
        let Some(layout) = layout.downcast::<WinLayout>() else {
            return;
        };
        layout.range_rects((range.start, range.end), |x, y, w, h| {
            out.push(Bounds::new(
                nsh_core::geometry::point(Points(x), Points(y)),
                nsh_core::geometry::size(Points(w), Points(h)),
            ));
        });
    }

    fn register_font(&self, data: &[u8]) -> Result<(), String> {
        let font = parse_font(data)?;
        let has_family = font_family_names(&font).next().is_some();
        if !has_family {
            return Err("the font has no family name".to_owned());
        }
        add_font(data)?;
        self.fonts.borrow_mut().clear();
        Ok(())
    }

    fn register_font_file(
        &self,
        resolve: &mut dyn FnMut() -> Option<std::path::PathBuf>,
    ) -> Result<bool, String> {
        let Some(path) = resolve() else {
            return Ok(false);
        };
        if add_font_file(&path)? {
            self.fonts.borrow_mut().clear();
            return Ok(true);
        }
        Ok(false)
    }
}

// --- Drawing --------------------------------------------------------------------------------

/// The text a view draws.
pub(crate) struct DrawnText {
    /// What it says (spans, colors).
    pub(crate) text: Arc<AttributedText>,
    /// The engine's layout of it.
    pub(crate) layout: TextLayout,
    /// Where the layout goes inside the view.
    pub(crate) content: Bounds<Points>,
    /// The selection of selectable text, kept across new content.
    selection: Option<Rc<Selection>>,
    /// The part of a selectable view's selection in this text (UTF-16,
    /// `start < end`), which [`crate::selectable_view`] sets.
    pub(crate) area_range: Cell<Option<(u32, u32)>>,
    /// The text shadow's effect, cached for the recording's settings.
    shadow: RefCell<Option<CachedShadow>>,
    /// Cached `paint_overflow` keyed by `(frame.width.to_bits(), frame.height.to_bits())`
    /// so repeated draw and damage queries stay O(1).
    overflow: Cell<Option<((u32, u32), TextOverflow)>>,
    /// Cached vertical reach `(above, below)` of underline / strikethrough
    /// decorations relative to a line's baseline, for vertical line culling.
    decoration_reach: Cell<Option<(f32, f32)>>,
}

struct CachedShadow {
    generation: u64,
    scale: f32,
    text_params: Option<IDWriteRenderingParams>,
    effect: ID2D1Effect,
}

/// `Text`: a text view's content changed.
pub(crate) fn set(
    view: &NshView,
    text: &Arc<AttributedText>,
    layout: &TextLayout,
    content: Bounds<Points>,
) {
    let old = view.state_mut().text.take();
    let was = old.as_ref().is_some_and(|o| o.text.is_selectable());
    // The area clamps it to the new content at the batch's end.
    let area_range = old.as_ref().and_then(|o| o.area_range.get());
    let selection = match old.and_then(|o| o.selection.map(|s| (s, o.text))) {
        Some((s, old)) if text.is_selectable() => {
            // Offsets into other text mean nothing: the selection goes,
            // and with it the view's place as the one selected, or the
            // keys of a selection (Escape, Ctrl+C) would stay taken for
            // a selection that is no more, with nothing left to clear it.
            if old.text != text.text && s.range.take().is_some() {
                forget_selected(view);
            }
            Some(s)
        }
        Some(_) => {
            forget_selected(view);
            None
        }
        None if text.is_selectable() => Some(Rc::new(Selection::default())),
        None => None,
    };
    view.state_mut().text = Some(DrawnText {
        text: text.clone(),
        layout: layout.clone(),
        content,
        selection,
        area_range: Cell::new(area_range),
        shadow: RefCell::new(None),
        overflow: Cell::new(None),
        decoration_reach: Cell::new(None),
    });
    if was != text.is_selectable() {
        // The I-beam.
        crate::input::style_changed(view);
    }
    view.changed();
}

/// Minimum display gamma for DirectWrite text rendering. Keeping Windows'
/// native default (`1.8`) avoids darkening dark-on-light CJK strokes while
/// preserving any higher value set in ClearType Tuner.
const MIN_TEXT_GAMMA: f32 = 1.8;

/// Minimum enhanced contrast for DirectWrite text rendering. Aligning with
/// Windows' native ClearType default (`0.5`) keeps grayscale stems matched to
/// Chromium/Skia without over-bolding light-mode text, while preserving any
/// higher value set in ClearType Tuner.
const MIN_TEXT_CONTRAST: f32 = 0.5;

thread_local! {
    /// Cached DirectWrite rendering params per `(HMONITOR as isize, symmetric)`.
    /// Kept thread-local so COM references release on the UI thread exit rather
    /// than inside `ExitProcess`, and cleared on `WM_SETTINGCHANGE`,
    /// `WM_DISPLAYCHANGE`, and device loss.
    static RENDERING_PARAMS: RefCell<FxHashMap<(isize, bool), IDWriteRenderingParams>> =
        RefCell::new(FxHashMap::default());
    /// Bumped whenever [`invalidate_rendering_params`] clears the cache so
    /// command-list caches (such as canvas recordings) know to re-record.
    static RENDERING_PARAMS_GENERATION: Cell<u64> = const { Cell::new(1) };
}

/// Drops the cached DirectWrite rendering params so the next frame picks up
/// updated ClearType, font-smoothing, or monitor settings.
pub(crate) fn invalidate_rendering_params() {
    let _ = RENDERING_PARAMS.try_with(|m| m.borrow_mut().clear());
    let _ = LIGHT_TEXT_PARAMS.try_with(|m| m.borrow_mut().clear());
    let _ = RENDERING_PARAMS_GENERATION.try_with(|g| g.set(g.get() + 1));
}

/// Generation bumped whenever [`invalidate_rendering_params`] runs.
pub(crate) fn rendering_params_generation() -> u64 {
    RENDERING_PARAMS_GENERATION.with(Cell::get)
}

/// Whether Windows font smoothing ("Smooth edges of screen fonts") is enabled.
///
/// `CreateRenderingParams` / `CreateMonitorRenderingParams` leave
/// `GetRenderingMode()` as `DWRITE_RENDERING_MODE_DEFAULT` even when font
/// smoothing is disabled, so overriding `DEFAULT` to `NATURAL_SYMMETRIC`
/// checks `SPI_GETFONTSMOOTHING` explicitly to preserve aliased rendering.
fn font_smoothing_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETFONTSMOOTHING, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut enabled = BOOL(1);
    // SAFETY: a BOOL out value, as `SPI_GETFONTSMOOTHING` expects.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETFONTSMOOTHING,
            0,
            Some(&mut enabled as *mut BOOL as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    !ok || enabled.as_bool()
}

/// DirectWrite rendering params for the monitor displaying `hwnd` at `scale`
/// pixels per point (or the default params when `hwnd` is invalid).
///
/// Starts from the monitor's ClearType Tuner settings (preserving gamma,
/// contrast, grid-fit mode, and aliased mode when font smoothing is
/// disabled) and applies minimum gamma and contrast floors matching
/// Chromium/Skia. At HiDPI (`scale > 1.0`, i.e. 125% and above), smoothed
/// text uses symmetric antialiasing (`DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC`)
/// so curves and strokes stay smooth on both axes; at 100% DPI (`scale <= 1.0`),
/// it leaves the mode as `DWRITE_RENDERING_MODE_DEFAULT` so DirectWrite follows
/// each font's `gasp` table and keeps horizontal CJK/Latin strokes on crisp
/// 1 px rows at small UI sizes.
///
/// Text is grayscale-antialiased (ClearType level `0`, flat pixel geometry),
/// as Windows 11's own title bars and WinUI text: subpixel ClearType leaves
/// blue and red fringes on light text over dark backgrounds, and would differ
/// from text drawn where ClearType has no background (translucent layers,
/// canvas recordings), which is grayscale anyway.
pub(crate) fn rendering_params(hwnd: HWND, scale: f32) -> Option<IDWriteRenderingParams> {
    let monitor = if hwnd.is_invalid() {
        HMONITOR::default()
    } else {
        // SAFETY: `MonitorFromWindow` accepts any `HWND` and returns a valid
        // monitor handle (or null when unavailable).
        unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
    };
    let symmetric = scale > 1.01;
    let key = (monitor.0 as isize, symmetric);
    if let Some(cached) = RENDERING_PARAMS.with_borrow(|m| m.get(&key).cloned()) {
        return Some(cached);
    }
    let params = build_rendering_params(monitor, symmetric)?;
    RENDERING_PARAMS.with_borrow_mut(|m| {
        m.insert(key, params.clone());
    });
    Some(params)
}

fn build_rendering_params(monitor: HMONITOR, symmetric: bool) -> Option<IDWriteRenderingParams> {
    let factory = crate::gfx::dwrite();
    // SAFETY: COM calls on the live free-threaded DirectWrite factory.
    unsafe {
        let base = if !monitor.is_invalid() {
            factory
                .CreateMonitorRenderingParams(monitor)
                .or_else(|_| factory.CreateRenderingParams())
        } else {
            factory.CreateRenderingParams()
        }
        .ok()?;
        let gamma = base.GetGamma().max(MIN_TEXT_GAMMA);
        let enhanced_contrast = base.GetEnhancedContrast().max(MIN_TEXT_CONTRAST);
        // DirectWrite's uncalibrated grayscale contrast defaults to 1.0 (twice
        // its 0.5 ClearType contrast), which visibly over-bolds dark-on-light
        // CJK strokes when NSH draws all text in grayscale mode. Keep grayscale
        // contrast aligned with the monitor's ClearType contrast instead.
        let grayscale_contrast = enhanced_contrast;
        let base_mode = base.GetRenderingMode();
        let grid_fit_mode = base
            .cast::<IDWriteRenderingParams2>()
            .map_or(DWRITE_GRID_FIT_MODE_DEFAULT, |p2| p2.GetGridFitMode());
        let rendering_mode =
            if base_mode == DWRITE_RENDERING_MODE_ALIASED || !font_smoothing_enabled() {
                DWRITE_RENDERING_MODE_ALIASED
            } else if symmetric {
                DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC
            } else {
                DWRITE_RENDERING_MODE_DEFAULT
            };
        let custom = factory
            .CreateCustomRenderingParams(
                gamma,
                enhanced_contrast,
                grayscale_contrast,
                0.0,
                DWRITE_PIXEL_GEOMETRY_FLAT,
                rendering_mode,
                grid_fit_mode,
            )
            .ok()?;
        Some(custom.into())
    }
}

/// A run's stretch of one span, whose decoration lines `paint` draws once
/// it has the line's all.
struct DecorationPiece<'a> {
    span: usize,
    style: &'a ResolvedTextStyle,
    font: &'a FontInfo,
    x: f32,
    width: f32,
    baseline: f32,
    over: Option<Color>,
    /// The glyphs drawn over its underline, which a solid one skips.
    ink: Option<UnderInk<'a>>,
}

/// Device resources text drawing shares (per device).
struct Resources {
    generation: u64,
    /// Round dots, square dots, round caps (wavy lines).
    dots: ID2D1StrokeStyle1,
    square_dots: ID2D1StrokeStyle1,
    round: ID2D1StrokeStyle1,
    /// A context of its own that records text shadows into command lists
    /// (the frame's context is mid-draw), and its brush.
    recorder: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
}

/// How much of NSH's extra gamma (above the system's) and of the enhanced
/// contrast text of `color` keeps. Windows itself draws light text on a
/// dark background with more ink than dark text on light (about +15%
/// grayscale, +20% ClearType at the system gamma of 1.8); NSH's gamma floor
/// of 2.0 adds more on top, so light text on a dark background (a
/// terminal's) looks bold next to other Windows apps. The extra eases off
/// as the color gets light and is gone at 75% luminance, the light-on-dark
/// factor Windows Terminal applies to enhanced contrast; the system gamma
/// itself is kept, so light text stays as heavy as native apps draw it.
fn light_text_contrast_scale(r: f32, g: f32, b: f32) -> f32 {
    let luminance = 0.30 * r + 0.59 * g + 0.11 * b;
    (4.0 * (0.75 - luminance)).clamp(0.0, 1.0)
}

thread_local! {
    /// `params` with the gamma and enhanced contrast eased for light text, per
    /// `(params, quantized scale)`; cleared with the rendering params.
    static LIGHT_TEXT_PARAMS: RefCell<FxHashMap<(usize, u8), IDWriteRenderingParams>> =
        RefCell::new(FxHashMap::default());
}

fn light_text_params(params: &IDWriteRenderingParams, level: u8) -> Option<IDWriteRenderingParams> {
    let key = (params.as_raw() as usize, level);
    if let Some(p) = LIGHT_TEXT_PARAMS.with_borrow(|m| m.get(&key).cloned()) {
        return Some(p);
    }
    let scale = level as f32 / 8.0;
    // SAFETY: COM calls on the live factory and params.
    let custom: IDWriteRenderingParams = unsafe {
        let contrast = params.GetEnhancedContrast() * scale;
        let grayscale = params
            .cast::<IDWriteRenderingParams1>()
            .map_or(params.GetEnhancedContrast(), |p1| {
                p1.GetGrayscaleEnhancedContrast()
            })
            * scale;
        let grid_fit = params
            .cast::<IDWriteRenderingParams2>()
            .map_or(DWRITE_GRID_FIT_MODE_DEFAULT, |p2| p2.GetGridFitMode());
        crate::gfx::dwrite()
            .CreateCustomRenderingParams(
                eased_gamma(params.GetGamma(), system_gamma(), scale),
                contrast,
                grayscale,
                params.GetClearTypeLevel(),
                params.GetPixelGeometry(),
                params.GetRenderingMode(),
                grid_fit,
            )
            .ok()?
            .into()
    };
    LIGHT_TEXT_PARAMS.with_borrow_mut(|m| {
        m.insert(key, custom.clone());
    });
    Some(custom)
}

/// The display gamma Windows itself renders text with (1.8 unless tuned).
fn system_gamma() -> f32 {
    // SAFETY: a COM call on the live free-threaded factory.
    unsafe { crate::gfx::dwrite().CreateRenderingParams() }.map_or(1.8, |p| unsafe { p.GetGamma() })
}

/// `gamma` with `1 - scale` of its excess over the system's `system` taken
/// off; never below the system gamma.
fn eased_gamma(gamma: f32, system: f32, scale: f32) -> f32 {
    system.min(gamma) + (gamma - system).max(0.0) * scale
}

/// Runs `draw` with `dc`'s text rendering params eased for text of
/// `color` (see [`light_text_contrast_scale`]), then restores them.
pub(crate) fn with_text_color<R>(
    dc: &ID2D1DeviceContext,
    color: &windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    draw: impl FnOnce() -> R,
) -> R {
    let level = (light_text_contrast_scale(color.r, color.g, color.b) * 8.0).round() as u8;
    if level >= 8 {
        return draw();
    }
    // SAFETY: a COM call on the live context.
    let current = unsafe { dc.GetTextRenderingParams() }.ok();
    let Some(eased) = current.as_ref().and_then(|p| light_text_params(p, level)) else {
        return draw();
    };
    // SAFETY: COM calls on the live context and params.
    unsafe { dc.SetTextRenderingParams(&eased) };
    let r = draw();
    unsafe { dc.SetTextRenderingParams(current.as_ref()) };
    r
}

thread_local! {
    static RESOURCES: RefCell<Option<Rc<Resources>>> = const { RefCell::new(None) };
}

pub(crate) fn clear_thread_cache() {
    let _ = RESOURCES.try_with(|r| r.borrow_mut().take());
    invalidate_rendering_params();
}

fn resources(gfx: &Gfx) -> Option<Rc<Resources>> {
    let generation = crate::gfx::generation();
    if let Some(r) = RESOURCES.with_borrow(|r| r.clone())
        && r.generation == generation
    {
        return Some(r);
    }
    let stroke = |cap, dashes: Option<&[f32]>| {
        let props = D2D1_STROKE_STYLE_PROPERTIES1 {
            transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
            startCap: cap,
            endCap: cap,
            dashCap: cap,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            dashStyle: if dashes.is_some() {
                D2D1_DASH_STYLE_CUSTOM
            } else {
                D2D1_DASH_STYLE_SOLID
            },
            dashOffset: 0.0,
        };
        // SAFETY: a COM call on the live factory.
        unsafe { gfx.factory.CreateStrokeStyle(&props, dashes) }
    };
    // SAFETY: COM calls on live objects.
    let made = (|| -> windows::core::Result<Resources> {
        let recorder = unsafe {
            gfx.device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?
        };
        let brush =
            unsafe { recorder.CreateSolidColorBrush(&crate::render::color_f(Color::BLACK), None)? };
        Ok(Resources {
            generation,
            dots: stroke(D2D1_CAP_STYLE_ROUND, Some(&[0.0, 2.0]))?,
            square_dots: stroke(D2D1_CAP_STYLE_FLAT, Some(&[1.0, 1.0]))?,
            round: stroke(D2D1_CAP_STYLE_ROUND, None)?,
            recorder,
            brush,
        })
    })();
    match made {
        Ok(r) => {
            let r = Rc::new(r);
            RESOURCES.with_borrow_mut(|slot| *slot = Some(r.clone()));
            Some(r)
        }
        Err(err) => {
            log::warn!("text: cannot make drawing resources: {err}");
            None
        }
    }
}

/// Local vertical intervals (view coordinates, points) covered by the current
/// visible window/clip and any partial-frame damage rects.
struct YClip {
    spans: [(f32, f32); 8],
    len: usize,
}

impl YClip {
    /// Computes local vertical intervals for `cx` when the current transform
    /// is axis-aligned and the pass is bounded by a window. Returns `None`
    /// during offscreen recordings or rotated/skewed transforms (draw all).
    fn from_cx(cx: &DrawCx<'_>) -> Option<Self> {
        let visible = cx.visible_window_bounds()?;
        if !visible.top.is_finite() || !visible.bottom.is_finite() {
            return None;
        }
        if !cx.transform.is_affine() {
            return None;
        }
        let t = cx.transform.to_3x2();
        if t.M12.abs() > 1e-5 || t.M21.abs() > 1e-5 || t.M22.abs() <= 1e-5 {
            return None;
        }
        let map_y = |w0: f32, w1: f32| {
            let a = (w0 - t.M32) / t.M22;
            let b = (w1 - t.M32) / t.M22;
            (a.min(b), a.max(b))
        };
        let mut spans = [(0.0f32, 0.0f32); 8];
        let mut len = 0usize;
        if let Some(damage) = cx.damage_rects() {
            if damage.len() <= spans.len() {
                for d in damage {
                    let top = d.top.max(visible.top);
                    let bottom = d.bottom.min(visible.bottom);
                    if top < bottom {
                        spans[len] = map_y(top, bottom);
                        len += 1;
                    }
                }
            } else {
                let mut min_top = f32::INFINITY;
                let mut max_bottom = f32::NEG_INFINITY;
                for d in damage {
                    let top = d.top.max(visible.top);
                    let bottom = d.bottom.min(visible.bottom);
                    if top < bottom {
                        min_top = min_top.min(top);
                        max_bottom = max_bottom.max(bottom);
                    }
                }
                if min_top < max_bottom {
                    spans[0] = map_y(min_top, max_bottom);
                    len = 1;
                }
            }
        } else if visible.top < visible.bottom {
            spans[0] = map_y(visible.top, visible.bottom);
            len = 1;
        }
        Some(Self { spans, len })
    }

    fn intersects(&self, top: f32, bottom: f32) -> bool {
        self.spans[..self.len]
            .iter()
            .any(|&(y0, y1)| bottom >= y0 && top <= y1)
    }
}

/// Draws glyph runs and decorations into one context.
struct Painter<'a> {
    dc: &'a ID2D1DeviceContext,
    brush: &'a ID2D1SolidColorBrush,
    /// `backgroundClip: "text"`: the view's background brush. A painter
    /// with one paints only that background, inside the glyphs, and leaves
    /// their colors and decorations to the text's own pass.
    fill: Option<&'a ID2D1Brush>,
    res: &'a Resources,
    /// Context world transform, to snap glyph baselines and decorations to
    /// device pixels under axis-aligned transforms.
    transform: Matrix3x2,
    /// Pixels per point.
    scale: f32,
    /// One device pixel (points): decorations snap to whole pixels.
    px: f32,
}

impl Painter<'_> {
    /// Snaps a local X coordinate to the nearest whole device pixel when the
    /// current world transform is axis-aligned (no rotation or shear).
    ///
    /// Under grayscale antialiasing without ClearType subpixel precision, a
    /// fractional line origin (from flexbox centering, padding, or fractional
    /// DPI) shifts integer-advance glyphs onto half-pixel boundaries and splits
    /// 1 px vertical stems into 2 px gray double-bars.
    fn snap_x(&self, x: f32) -> f32 {
        let t = &self.transform;
        if t.M12.abs() < 1e-5 && t.M21.abs() < 1e-5 && t.M11.abs() > 1e-5 {
            let dev_x = (t.M11 * x + t.M31) * self.scale;
            (dev_x.round() / self.scale - t.M31) / t.M11
        } else {
            x
        }
    }

    /// Snaps a local Y coordinate to the nearest whole device pixel when the
    /// current world transform is axis-aligned (no rotation or shear).
    ///
    /// `DrawGlyphRun` does not snap baselines to pixels the way
    /// `DrawTextLayout` does; under `NATURAL_SYMMETRIC` vertical
    /// antialiasing, fractional baselines (from font metrics, flexbox
    /// centering, or fractional DPI scales like 125% / 150%) blur horizontal
    /// strokes and baselines.
    fn snap_y(&self, y: f32) -> f32 {
        let t = &self.transform;
        if t.M12.abs() < 1e-5 && t.M21.abs() < 1e-5 && t.M22.abs() > 1e-5 {
            let dev_y = (t.M22 * y + t.M32) * self.scale;
            (dev_y.round() / self.scale - t.M32) / t.M22
        } else {
            y
        }
    }

    fn color(&self, c: Color) -> &ID2D1SolidColorBrush {
        // SAFETY: a COM call on a live brush.
        unsafe { self.brush.SetColor(&crate::render::color_f(c)) };
        self.brush
    }

    #[allow(clippy::too_many_arguments)]
    fn glyphs(
        &self,
        face: &IDWriteFontFace,
        size: f32,
        glyphs: &[u16],
        advances: &[f32],
        offsets: &[DWRITE_GLYPH_OFFSET],
        bidi: u32,
        x: f32,
        y: f32,
        color: Color,
    ) {
        if glyphs.is_empty() || (self.fill.is_none() && color.is_transparent()) {
            return;
        }
        let run = DWRITE_GLYPH_RUN {
            // SAFETY: borrowed without a reference: the run does not
            // outlive `face` and never releases it (`ManuallyDrop`).
            fontFace: unsafe { std::mem::transmute_copy(face) },
            fontEmSize: size,
            glyphCount: glyphs.len() as u32,
            glyphIndices: glyphs.as_ptr(),
            glyphAdvances: advances.as_ptr(),
            glyphOffsets: offsets.as_ptr(),
            isSideways: false.into(),
            bidiLevel: bidi,
        };
        if let Some(fill) = self.fill {
            // SAFETY: a COM call between BeginDraw and EndDraw; the arrays
            // outlive it.
            unsafe {
                self.dc.DrawGlyphRun(
                    Vector2 { X: x, Y: y },
                    &run,
                    None,
                    fill,
                    DWRITE_MEASURING_MODE_NATURAL,
                )
            };
            return;
        }
        let brush = self.color(color);
        let color_f = crate::render::color_f(color);
        // SAFETY: a COM call between BeginDraw and EndDraw; the arrays
        // outlive it.
        with_text_color(self.dc, &color_f, || unsafe {
            self.dc.DrawGlyphRun(
                Vector2 { X: x, Y: y },
                &run,
                None,
                brush,
                DWRITE_MEASURING_MODE_NATURAL,
            )
        });
    }

    /// Draws `layout`'s glyphs at `(ox, oy)`, colored by `text`'s spans (or
    /// all in `over`), and their decorations.
    fn paint(
        &self,
        text: &AttributedText,
        layout: &WinLayout,
        ox: f32,
        oy: f32,
        over: Option<Color>,
    ) {
        self.paint_clipped(text, layout, ox, oy, over, None, (0.0, 0.0));
    }

    /// [`Self::paint`] skipping lines whose padded ink and decoration bounds
    /// fall outside every interval of `y_clip`.
    #[allow(clippy::too_many_arguments)]
    fn paint_clipped(
        &self,
        text: &AttributedText,
        layout: &WinLayout,
        ox: f32,
        oy: f32,
        over: Option<Color>,
        y_clip: Option<&YClip>,
        deco_reach: (f32, f32),
    ) {
        let default = ResolvedTextStyle::default();
        let style = |index: u32| {
            text.spans
                .get(span_at(&text.spans, index))
                .map_or(&default, |s| &s.style)
        };
        // A line's decorated stretches, whose lines are drawn after its
        // glyphs.
        let mut pieces = Vec::new();
        for line in &layout.lines {
            if let Some(clip) = y_clip {
                let glyph_pad = (line.max_em * 0.5).max(4.0);
                let top = oy + line.ink_y.0 - glyph_pad - deco_reach.0;
                let bottom = oy + line.ink_y.1 + glyph_pad + deco_reach.1;
                if !clip.intersects(top, bottom) {
                    continue;
                }
            }
            #[cfg(test)]
            LINES_DRAWN.with(|n| n.set(n.get() + 1));
            // Shift the whole line by one sub-pixel delta so its left edge
            // lands on a whole device pixel without disturbing spacing between
            // adjacent runs on the same line (font fallbacks, weight changes,
            // or inline spans).
            let line_left = ox + line.info.x.0;
            let line_ox = ox + (self.snap_x(line_left) - line_left);
            pieces.clear();
            for run in &layout.runs[line.runs.clone()] {
                let baseline = self.snap_y(oy + run.baseline);
                let rtl = run.rtl();
                let n = run.glyphs.len();
                if let (Some(layers), None) = (&run.layers, over) {
                    let first = run.indices.first().copied().unwrap_or(0);
                    let s = style(first);
                    let draw_layers = |s: &ResolvedTextStyle| {
                        for l in layers.iter() {
                            self.glyphs(
                                &l.face.0,
                                l.size,
                                &l.glyphs,
                                &l.advances,
                                &l.offsets,
                                run.bidi,
                                line_ox + run.x + l.dx,
                                baseline + l.dy,
                                l.color.unwrap_or(s.color),
                            );
                        }
                    };
                    let hidden = |i: usize| style(run.indices[i]).hidden;
                    if !text.has_hidden() || !(0..n).any(hidden) {
                        draw_layers(s);
                        if !s.decoration.is_none() {
                            pieces.push(DecorationPiece {
                                span: span_at(&text.spans, first),
                                style: s,
                                font: &run.font,
                                x: line_ox + run.left(),
                                width: run.width(),
                                baseline,
                                over: None,
                                // Color glyphs (emoji) sit on the baseline.
                                ink: None,
                            });
                        }
                        continue;
                    }
                    // Hidden runs draw nothing, and a color layer's glyphs (in
                    // the font's own colors) do not map back to the run's: each
                    // shown piece of the run is drawn clipped to its extent.
                    let mut pen = 0.0;
                    let mut i = 0;
                    while i < n {
                        let h = hidden(i);
                        let mut j = i + 1;
                        while j < n && hidden(j) == h {
                            j += 1;
                        }
                        let w: f32 = run.advances[i..j].iter().sum();
                        let left = if rtl { run.x - pen - w } else { run.x + pen };
                        if !h {
                            let s = style(run.indices[i]);
                            let size = run.font.size;
                            let clip = rect_f(line_ox + left, baseline - 2.0 * size, w, 4.0 * size);
                            // SAFETY: COM calls between BeginDraw and EndDraw,
                            // the clip popped after the layers are drawn.
                            unsafe {
                                self.dc
                                    .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED)
                            };
                            draw_layers(s);
                            // SAFETY: as above.
                            unsafe { self.dc.PopAxisAlignedClip() };
                            if !s.decoration.is_none() {
                                pieces.push(DecorationPiece {
                                    span: span_at(&text.spans, run.indices[i]),
                                    style: s,
                                    font: &run.font,
                                    x: line_ox + left,
                                    width: w,
                                    baseline,
                                    over: None,
                                    ink: None,
                                });
                            }
                        }
                        pen += w;
                        i = j;
                    }
                    continue;
                }
                let mut pen = 0.0;
                let mut i = 0;
                while i < n {
                    let span = span_at(&text.spans, run.indices[i]);
                    let mut j = i + 1;
                    while j < n && span_at(&text.spans, run.indices[j]) == span {
                        j += 1;
                    }
                    let s = text.spans.get(span).map_or(&default, |s| &s.style);
                    let w: f32 = run.advances[i..j].iter().sum();
                    let origin = if rtl { run.x - pen } else { run.x + pen };
                    if s.hidden {
                        // Nothing of a hidden run is drawn, in a shadow's or an
                        // animated color either.
                        pen += w;
                        i = j;
                        continue;
                    }
                    self.glyphs(
                        &run.font.face.0,
                        run.font.size,
                        &run.glyphs[i..j],
                        &run.advances[i..j],
                        &run.offsets[i..j],
                        run.bidi,
                        line_ox + origin,
                        baseline,
                        over.unwrap_or(s.color),
                    );
                    let left = if rtl { origin - w } else { origin };
                    if !s.decoration.is_none() {
                        pieces.push(DecorationPiece {
                            span,
                            style: s,
                            font: &run.font,
                            x: line_ox + left,
                            width: w,
                            baseline,
                            over,
                            ink: Some(UnderInk {
                                face: &run.font.face.0,
                                size: run.font.size,
                                glyphs: &run.glyphs[i..j],
                                advances: &run.advances[i..j],
                                offsets: &run.offsets[i..j],
                                rtl,
                                x: line_ox + origin,
                            }),
                        });
                    }
                    pen += w;
                    i = j;
                }
            }
            // The pieces of one span side by side (its text in several
            // fonts) make one line, whose dashes run on across them.
            nsh_core::decoration_strokes(
                &pieces,
                |p| ((p.span, p.baseline), Points(p.x), Points(p.x + p.width)),
                |run, left, right| {
                    if self.fill.is_some() {
                        return;
                    }
                    for piece in run {
                        self.decorate(piece, (left.0, (right - left).0));
                    }
                },
            );
        }
    }

    /// Draws the underline / strikethrough of `piece`, part of a line
    /// `extent` (left edge and width) its dashes are laid out over.
    ///
    /// Thicknesses, gaps and offsets are whole device pixels (at least
    /// one): a font's sub-pixel underline would otherwise blur the two
    /// lines of `double` into one, and dots and waves into a smudge.
    ///
    /// A solid underline sits where the browser puts it and breaks where the
    /// ink of the glyphs drawn over it crosses it, as CoreText and browsers
    /// draw one (`text-decoration-skip-ink: auto`): the descenders of
    /// `g j p q y` stand in a gap instead of running through the line.
    fn decorate(&self, piece: &DecorationPiece<'_>, extent: (f32, f32)) {
        let &DecorationPiece {
            style,
            font,
            x,
            width,
            baseline,
            over,
            ..
        } = piece;
        let d = style.decoration;
        if !d.underline && !d.line_through || width <= 0.0 {
            return;
        }
        let px = self.px;
        let pixels = |v: f32| (v / px).round().max(1.0) * px;
        let color = over.unwrap_or(style.decoration_color.unwrap_or(style.color));
        if color.is_transparent() {
            return;
        }
        let line = |top: f32, thickness: f32, ink: Option<&UnderInk<'_>>| {
            let t = pixels(style.decoration_thickness.map_or(thickness, |t| t.0));
            // The line's top below the baseline before snapping: the same on
            // every line, so each glyph's ink is measured once.
            let below = top - baseline;
            let top = self.snap_y(top);
            let mid = top + t / 2.0;
            let brush = self.color(color);
            let stroke = |style: &ID2D1StrokeStyle1| {
                // SAFETY: a COM call between BeginDraw and EndDraw.
                unsafe {
                    self.dc.DrawLine(
                        Vector2 { X: x, Y: mid },
                        Vector2 {
                            X: x + width,
                            Y: mid,
                        },
                        brush,
                        t,
                        style,
                    )
                };
            };
            match style.decoration_style {
                DecorationStyle::Solid => {
                    let mut gaps = ink.map(|ink| ink.gaps(below, t)).unwrap_or_default();
                    for (l, r) in nsh_core::SkipInk::pieces(x, x + width, &mut gaps) {
                        // SAFETY: as above.
                        unsafe { self.dc.FillRectangle(&rect_f(l, top, r - l, t), brush) };
                    }
                }
                DecorationStyle::Double => {
                    // Two lines of the thickness, as far apart (as CSS),
                    // centered where the single line goes: below it, the
                    // second line of small text would fall out of its box.
                    for y in [top - t, top + t] {
                        // SAFETY: as above.
                        unsafe { self.dc.FillRectangle(&rect_f(x, y, width, t), brush) };
                    }
                }
                DecorationStyle::Dashed => {
                    // Whole dashes at both ends of the whole line; this
                    // piece draws its part of them, their edges on whole
                    // device pixels.
                    let (left, length) = extent;
                    let dashes = nsh_core::DecorationDashes::new(Points(length), Points(t));
                    for (start, end) in dashes.within(Points(x - left), Points(x + width - left)) {
                        let (start, end) = (self.snap_x(left + start.0), self.snap_x(left + end.0));
                        if end > start {
                            // SAFETY: as above.
                            unsafe {
                                self.dc
                                    .FillRectangle(&rect_f(start, top, end - start, t), brush)
                            };
                        }
                    }
                }
                // Round dots, a dot apart; thin dots stay square: round
                // ones would only be antialiasing.
                DecorationStyle::Dotted if t >= 3.0 * px => stroke(&self.res.dots),
                DecorationStyle::Dotted => stroke(&self.res.square_dots),
                DecorationStyle::Wavy => {
                    let amplitude = pixels((t * 1.5).max(2.0 * px));
                    let step = amplitude * 2.0;
                    // Each half wave as four segments of a sine.
                    let mut from = Vector2 { X: x, Y: mid };
                    let mut cx = x;
                    let mut up = true;
                    while cx < x + width {
                        let nx = (cx + step).min(x + width);
                        for k in 1..=4 {
                            let f = k as f32 / 4.0;
                            let sign = if up { -1.0 } else { 1.0 };
                            let to = Vector2 {
                                X: cx + (nx - cx) * f,
                                Y: mid + sign * amplitude * (f * std::f32::consts::PI).sin(),
                            };
                            // SAFETY: as above.
                            unsafe { self.dc.DrawLine(from, to, brush, t, &self.res.round) };
                            from = to;
                        }
                        cx = nx;
                        up = !up;
                    }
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
                    None => baseline - font.underline.0,
                },
            };
            line(top, font.underline.1, piece.ink.as_ref());
        }
        if d.line_through {
            line(baseline - font.strikethrough.0, font.strikethrough.1, None);
        }
    }
}

/// Glyphs an underline runs under: a stretch of a run, drawn from its pen
/// position `x` (leftwards when `rtl`).
struct UnderInk<'a> {
    face: &'a IDWriteFontFace,
    size: f32,
    glyphs: &'a [u16],
    advances: &'a [f32],
    offsets: &'a [DWRITE_GLYPH_OFFSET],
    rtl: bool,
    x: f32,
}

/// Face, glyph, size, band top and bottom (bits).
type InkKey = (usize, u16, u32, u32, u32);

thread_local! {
    /// Where each glyph's ink crosses an underline band, from its left
    /// edge: outlines are only taken once per glyph, not every frame.
    /// Bounded: animated font sizes make new keys every frame.
    static INK: RefCell<FxHashMap<InkKey, Option<(f32, f32)>>> =
        RefCell::new(FxHashMap::default());
}

impl UnderInk<'_> {
    /// Where the glyphs' ink crosses a line `top` below the baseline and
    /// `thickness` thick, widened by the clearance (`nsh_core::SkipInk`):
    /// the gaps to leave in it, in no order.
    fn gaps(&self, top: f32, thickness: f32) -> Vec<(f32, f32)> {
        let band = nsh_core::SkipInk::band(top, thickness, self.size);
        let mut gaps = Vec::new();
        let mut pen = 0.0;
        for (k, &glyph) in self.glyphs.iter().enumerate() {
            let advance = self.advances.get(k).copied().unwrap_or(0.0);
            let offset = self.offsets.get(k).map_or(0.0, |o| o.advanceOffset);
            // The glyph's left edge: an RTL glyph is drawn leftwards of its
            // pen position, and its offset moves it further left.
            let left = if self.rtl {
                self.x - pen - advance - offset
            } else {
                self.x + pen + offset
            };
            pen += advance;
            // CJK glyphs are drawn over (`SkipInk::draws_over`).
            if nsh_core::SkipInk::draws_over(advance, self.size) {
                continue;
            }
            let key = (
                self.face.as_raw() as usize,
                glyph,
                self.size.to_bits(),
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
                let span = glyph_band(self.face, self.size, glyph, &band);
                cache.insert(key, span);
                span
            });
            band.push(&mut gaps, span.map(|(l, r)| (left + l, left + r)));
        }
        gaps
    }
}

/// The left and right edges (from its left edge, drawn left to right) of
/// where `glyph`'s outline crosses `band`: the outline intersected with
/// the band's rectangle, by Direct2D. A glyph's vertical offset (rare:
/// marks) is not followed.
fn glyph_band(
    face: &IDWriteFontFace,
    size: f32,
    glyph: u16,
    band: &nsh_core::SkipInk,
) -> Option<(f32, f32)> {
    let gfx = crate::gfx::get().ok()?;
    // SAFETY: COM calls on live objects; each sink is closed before its
    // geometry is read.
    unsafe {
        let outline = gfx.factory.CreatePathGeometry().ok()?;
        let sink = outline.Open().ok()?;
        face.GetGlyphRunOutline(size, &glyph, None, None, 1, false, false, &sink)
            .ok()?;
        sink.Close().ok()?;
        let rect = gfx
            .factory
            .CreateRectangleGeometry(&rect_f(
                -4.0 * size,
                band.top,
                8.0 * size,
                band.bottom - band.top,
            ))
            .ok()?;
        let crossed = gfx.factory.CreatePathGeometry().ok()?;
        let sink = crossed.Open().ok()?;
        outline
            .CombineWithGeometry(&rect, D2D1_COMBINE_MODE_INTERSECT, None, 0.05, &sink)
            .ok()?;
        sink.Close().ok()?;
        let bounds = crossed.GetBounds(None).ok()?;
        (bounds.right > bounds.left).then_some((bounds.left, bounds.right))
    }
}

/// The selection highlight's color: `selectionColor` or the system's
/// highlight, a translucent color as written and an opaque one at about
/// 30% (`nsh_core::selection::highlight_color`).
fn selection_tint(text: &AttributedText) -> Color {
    let base = text.selection_color.unwrap_or_else(|| {
        use windows::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, GetSysColor};
        // SAFETY: a plain query.
        let c = unsafe { GetSysColor(COLOR_HIGHLIGHT) };
        Color::rgba(c as u8, (c >> 8) as u8, (c >> 16) as u8, 255)
    });
    nsh_core::selection::highlight_color(base, nsh_core::geometry::percentage(0.3))
}

/// How far a text view's decorations and `textShadow` may reach beyond each
/// edge of its frame box (points, non-negative).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct TextOverflow {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

/// How far a text view's decorations and `textShadow` may reach beyond each
/// edge of its frame box (points; zero without either).
///
/// Underlines (`Double`, `Wavy`, thick or offset ones) and `textShadow` (blur
/// radius and positive/negative offsets) can paint outside the layout box;
/// unclipped text views widen their content clip, damage and layer bounds by
/// this much (`overflow: hidden` still clips to the frame).
pub(crate) fn paint_overflow(state: &ViewState) -> TextOverflow {
    let Some(drawn) = &state.text else {
        return TextOverflow::default();
    };
    let key = (
        state.frame.size.width.0.to_bits(),
        state.frame.size.height.0.to_bits(),
    );
    if let Some((cached_key, cached)) = drawn.overflow.get()
        && cached_key == key
    {
        return cached;
    }
    let mut out = decoration_overflow(state);
    // Glyphs under a tight `lineHeight` may reach above and below the frame
    // too.
    let (above, below) = vertical_overflow(state);
    out.top = out.top.max(above.ceil());
    out.bottom = out.bottom.max(below.ceil());
    drawn.overflow.set(Some((key, out)));
    out
}

/// Maximum vertical reach `(above, below)` of underline / strikethrough
/// decorations relative to a line's baseline, cached on `DrawnText` so
/// vertical line culling never clips tall or offset decorations.
fn decoration_reach(drawn: &DrawnText, layout: &WinLayout) -> (f32, f32) {
    if let Some(cached) = drawn.decoration_reach.get() {
        return cached;
    }
    let has_decoration = drawn.text.spans.iter().any(|s| {
        !s.style.hidden
            && s.start < s.end
            && (s.style.decoration.underline || s.style.decoration.line_through)
    });
    if !has_decoration || layout.runs.is_empty() {
        drawn.decoration_reach.set(Some((0.0, 0.0)));
        return (0.0, 0.0);
    }
    let mut max_under_pos = 0.0_f32;
    let mut min_under_pos = f32::INFINITY;
    let mut max_under_t = 0.0_f32;
    let mut max_strike_pos = 0.0_f32;
    let mut min_strike_pos = f32::INFINITY;
    let mut max_strike_t = 0.0_f32;
    for run in &layout.runs {
        max_under_pos = max_under_pos.max(run.font.underline.0);
        min_under_pos = min_under_pos.min(run.font.underline.0);
        max_under_t = max_under_t.max(run.font.underline.1);
        max_strike_pos = max_strike_pos.max(run.font.strikethrough.0);
        min_strike_pos = min_strike_pos.min(run.font.strikethrough.0);
        max_strike_t = max_strike_t.max(run.font.strikethrough.1);
    }
    let (mut above, mut below) = (0.0_f32, 0.0_f32);
    let mut add = |top_below_baseline: f32, raw_t: f32, deco_style: DecorationStyle| {
        let t = (raw_t.max(0.0) + 0.5).max(1.0);
        let (extra_above, extra_below) = match deco_style {
            DecorationStyle::Solid | DecorationStyle::Dashed | DecorationStyle::Dotted => {
                (0.0, 0.0)
            }
            DecorationStyle::Double => (t, t),
            DecorationStyle::Wavy => {
                let amp = (t * 1.5).max(2.0) + 0.5;
                (amp, amp)
            }
        };
        above = above.max((-(top_below_baseline - extra_above - 1.0)).max(0.0));
        below = below.max((top_below_baseline + t + extra_below + 1.0).max(0.0));
    };
    for s in &drawn.text.spans {
        if s.style.hidden || s.start >= s.end {
            continue;
        }
        let d = s.style.decoration;
        if d.underline {
            let (auto_top, auto_t) = nsh_core::TextDecoration::auto_underline(
                s.style.font_size.0,
                s.style.decoration_thickness.map(|t| t.0),
            );
            let raw_t = s
                .style
                .decoration_thickness
                .map_or(auto_t.max(max_under_t), |t| t.0);
            match s.style.underline_offset {
                Some(offset) => add(offset.0, raw_t, s.style.decoration_style),
                None => {
                    add(auto_top, raw_t, s.style.decoration_style);
                    add(-max_under_pos, raw_t, s.style.decoration_style);
                    if min_under_pos < max_under_pos {
                        add(-min_under_pos, raw_t, s.style.decoration_style);
                    }
                }
            }
        }
        if d.line_through {
            let raw_t = s.style.decoration_thickness.map_or(max_strike_t, |t| t.0);
            add(-max_strike_pos, raw_t, s.style.decoration_style);
            if min_strike_pos < max_strike_pos {
                add(-min_strike_pos, raw_t, s.style.decoration_style);
            }
        }
    }
    drawn.decoration_reach.set(Some((above, below)));
    (above, below)
}

fn decoration_overflow(state: &ViewState) -> TextOverflow {
    let Some(drawn) = &state.text else {
        return TextOverflow::default();
    };
    let shadow = drawn.text.shadow.filter(|s| !s.color.is_transparent());
    let has_decoration = drawn.text.spans.iter().any(|s| {
        !s.style.hidden
            && s.start < s.end
            && (s.style.decoration.underline || s.style.decoration.line_through)
    });
    if shadow.is_none() && !has_decoration {
        return TextOverflow::default();
    }
    let Some(layout) = drawn.layout.downcast::<WinLayout>() else {
        return TextOverflow::default();
    };
    if layout.runs.is_empty() {
        return TextOverflow::default();
    }

    let mut out = TextOverflow::default();
    if has_decoration {
        let (ox, oy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
        let w = state.frame.size.width.0;
        let mut min_baseline = f32::INFINITY;
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_strike_pos = 0.0_f32;
        let mut min_strike_pos = f32::INFINITY;
        let mut max_strike_thickness = 0.0_f32;
        for run in &layout.runs {
            min_baseline = min_baseline.min(oy + run.baseline);
            let left = ox + run.left();
            min_x = min_x.min(left);
            max_x = max_x.max(left + run.width());
            max_strike_pos = max_strike_pos.max(run.font.strikethrough.0);
            min_strike_pos = min_strike_pos.min(run.font.strikethrough.0);
            max_strike_thickness = max_strike_thickness.max(run.font.strikethrough.1);
        }

        let mut add_line = |top_below_baseline: f32, raw_t: f32, deco_style: DecorationStyle| {
            // `Painter::decorate` snaps thickness to whole device pixels (at
            // least 1 px). Across all scales >= 1.0 (`px <= 1.0`),
            // `pixels(raw_t) <= (raw_t + 0.5).max(1.0)`.
            let t = (raw_t.max(0.0) + 0.5).max(1.0);
            let (extra_above, extra_below, extra_horiz) = match deco_style {
                DecorationStyle::Solid | DecorationStyle::Dashed => (0.0, 0.0, 0.0),
                // Round dot caps (`t >= 3 * px`) reach `t / 2` past the line ends.
                DecorationStyle::Dotted => (0.0, 0.0, t / 2.0),
                // Two lines of thickness `t` at `top - t` and `top + t`.
                DecorationStyle::Double => (t, t, 0.0),
                // Wave centered at `top + t / 2` with
                // `amplitude = pixels((t * 1.5).max(2 * px))` and round-capped
                // stroke width `t`. Worst-case `px = 1.0` for scales >= 1.0.
                DecorationStyle::Wavy => {
                    let amplitude = (t * 1.5).max(2.0) + 0.5;
                    (amplitude, amplitude, t / 2.0)
                }
            };
            // +1 pt covers `snap_y` (up to 0.5 px) and stroke antialiasing.
            let reach_below = (top_below_baseline + t + extra_below + 1.0).max(0.0);
            out.bottom = out.bottom.max(reach_below);
            let top_y = min_baseline + top_below_baseline - extra_above - 1.0;
            if top_y < 0.0 {
                out.top = out.top.max(-top_y);
            }
            if extra_horiz > 0.0 {
                // Round caps plus `snap_x` (up to 0.5 px).
                let cap = extra_horiz + 0.5;
                if min_x - cap < 0.0 {
                    out.left = out.left.max(cap - min_x);
                }
                if max_x + cap > w {
                    out.right = out.right.max(max_x + cap - w);
                }
            }
        };

        for s in &drawn.text.spans {
            if s.style.hidden || s.start >= s.end {
                continue;
            }
            let d = s.style.decoration;
            if d.underline {
                let (auto_top, auto_thickness) = nsh_core::TextDecoration::auto_underline(
                    s.style.font_size.0,
                    s.style.decoration_thickness.map(|t| t.0),
                );
                let top_below = s.style.underline_offset.map_or(auto_top, |o| o.0);
                let raw_t = s.style.decoration_thickness.map_or(auto_thickness, |t| t.0);
                add_line(top_below, raw_t, s.style.decoration_style);
            }
            if d.line_through {
                let raw_t = s
                    .style
                    .decoration_thickness
                    .map_or(max_strike_thickness, |t| t.0);
                add_line(-max_strike_pos, raw_t, s.style.decoration_style);
                if min_strike_pos < max_strike_pos {
                    add_line(-min_strike_pos, raw_t, s.style.decoration_style);
                }
            }
        }
    }

    if let Some(shadow) = shadow {
        // `draw_shadow` uses `CLSID_D2D1Shadow` with `sigma = radius / 2.0`,
        // whose 3-sigma Gaussian kernel reaches `1.5 * radius` (matching
        // `decor::outset`), plus 1 pt for linear-filter and snapping AA.
        let blur = if shadow.radius.0 > 0.0 {
            1.5 * shadow.radius.0 + 1.0
        } else {
            0.0
        };
        let dx = shadow.offset_x.0;
        let dy = shadow.offset_y.0;
        // Unblurred offset shadows can also snap up by up to 1 px at
        // fractional DPI scales.
        let unblurred_snap = if blur == 0.0 { 1.0 } else { 0.0 };
        let side = |reach: f32| {
            if reach > 0.0 {
                reach + unblurred_snap
            } else {
                0.0
            }
        };
        // Shadow paints both glyphs and decorations, so its reach stacks on
        // top of any decoration overflow.
        out.left += side(blur - dx);
        out.top += side(blur - dy);
        out.right += side(blur + dx);
        out.bottom += side(blur + dy);
    }

    TextOverflow {
        left: out.left.ceil(),
        top: out.top.ceil(),
        right: out.right.ceil(),
        bottom: out.bottom.ceil(),
    }
}

/// How far above and below its frame a text's glyphs (under a tight
/// `lineHeight`) may reach (points, `(above, below)`); decorations are
/// `decoration_overflow`'s.
/// A view with visible overflow widens its content clip and painted area
/// by this much (`overflow: hidden` still cuts them).
pub(crate) fn vertical_overflow(state: &ViewState) -> (f32, f32) {
    let Some(drawn) = &state.text else {
        return (0.0, 0.0);
    };
    let Some(layout) = drawn.layout.downcast::<WinLayout>() else {
        return (0.0, 0.0);
    };
    layout_vertical_overflow(layout, drawn.content.origin.y.0, state.frame.size.height.0)
}

fn layout_vertical_overflow(layout: &WinLayout, oy: f32, h: f32) -> (f32, f32) {
    let (mut above, mut below) = (0.0_f32, 0.0_f32);
    for line in &layout.lines {
        let line_baseline = oy + line.info.y.0 + line.info.ascender.0;
        // Only widen for lines whose baseline sits inside the frame, so a
        // fixed-height box still clips extra lines that overflow it, while
        // shifted runs on a visible line keep their vertical reach.
        if line_baseline >= 0.0 && line_baseline <= h {
            for run in &layout.runs[line.runs.clone()] {
                let baseline = oy + run.baseline;
                above = above.max((run.font.extents.0 - baseline).max(0.0));
                below = below.max((baseline + run.font.extents.1 - h).max(0.0));
            }
        }
    }
    (above.ceil(), below.ceil())
}

/// Draws a text view's text.
pub(crate) fn draw(cx: &mut DrawCx<'_>, state: &ViewState) {
    let Some(drawn) = &state.text else { return };
    let Some(layout) = drawn.layout.downcast::<WinLayout>() else {
        return;
    };
    let (ox, oy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
    let y_clip = YClip::from_cx(cx);
    let y_clip = y_clip.as_ref();
    draw_clipped_background(cx, state, drawn, layout, y_clip);
    if drawn.text.has_backgrounds() {
        layout.background_rects_clipped(&drawn.text, oy, y_clip, |x, y, w, h, r, color| {
            let rr = windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT {
                rect: rect_f(ox + x, oy + y, w, h),
                radiusX: r,
                radiusY: r,
            };
            // SAFETY: a COM call between BeginDraw and EndDraw.
            unsafe { cx.dc.FillRoundedRectangle(&rr, cx.solid(color)) };
        });
    }
    let range = drawn.selection.as_ref().and_then(|s| s.range.get());
    if let Some(range) = range.or_else(|| drawn.area_range.get()) {
        let brush = cx.solid(selection_tint(&drawn.text));
        // Hidden characters show no highlight, as nothing of them shows.
        for shown in drawn.text.visible_ranges(range.0..range.1) {
            layout.range_rects_clipped((shown.start, shown.end), oy, y_clip, |x, y, w, h| {
                // SAFETY: a COM call between BeginDraw and EndDraw.
                unsafe { cx.dc.FillRectangle(&rect_f(ox + x, oy + y, w, h), brush) };
            });
        }
    }
    if layout.runs.is_empty() {
        return;
    }
    let Some(res) = resources(cx.gfx) else { return };
    let brush = cx.solid(Color::BLACK).clone();
    let scale = cx.scale.max(0.01);
    let painter = Painter {
        fill: None,
        dc: cx.dc,
        brush: &brush,
        res: &res,
        transform: cx.transform.to_3x2(),
        scale,
        px: 1.0 / scale,
    };
    let deco = decoration_reach(drawn, layout);
    if let Some(shadow) = drawn.text.shadow
        && !shadow.color.is_transparent()
    {
        if shadow.radius <= Points::ZERO {
            painter.paint_clipped(
                &drawn.text,
                layout,
                ox + shadow.offset_x.0,
                oy + shadow.offset_y.0,
                Some(shadow.color),
                y_clip,
                deco,
            );
        } else {
            draw_shadow(cx, &res, drawn, layout, shadow);
        }
    }
    // An animated color, or a transition of the text's color, over the
    // runs' own.
    let color = state
        .anim
        .color
        .or_else(|| state.live.as_ref()?.text_color());
    painter.paint_clipped(&drawn.text, layout, ox, oy, color, y_clip, deco);
}

/// `backgroundClip: "text"`: paints the view's background inside its
/// text's glyphs, under everything the text draws, as in CSS: a text color
/// that is not transparent covers it.
fn draw_clipped_background(
    cx: &mut DrawCx<'_>,
    state: &ViewState,
    drawn: &DrawnText,
    layout: &WinLayout,
    y_clip: Option<&YClip>,
) {
    let Some(fill) = crate::decor::text_clip_brush(cx, state) else {
        return;
    };
    let Some(res) = resources(cx.gfx) else { return };
    let brush = cx.solid(Color::BLACK).clone();
    let scale = cx.scale.max(0.01);
    let painter = Painter {
        fill: Some(&fill),
        dc: cx.dc,
        brush: &brush,
        res: &res,
        transform: cx.transform.to_3x2(),
        scale,
        px: 1.0 / scale,
    };
    let (ox, oy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
    painter.paint_clipped(&drawn.text, layout, ox, oy, None, y_clip, (0.0, 0.0));
}

/// Draws a blurred text shadow from a cached glyph recording through
/// Direct2D's shadow effect.
fn draw_shadow(
    cx: &DrawCx<'_>,
    res: &Resources,
    drawn: &DrawnText,
    layout: &WinLayout,
    shadow: nsh_core::TextShadow,
) {
    let generation = crate::gfx::generation();
    let scale = cx.scale.max(0.01);
    let mut cache = drawn.shadow.borrow_mut();
    if cache.as_ref().is_none_or(|shadow| {
        shadow.generation != generation
            || shadow.scale != scale
            || shadow.text_params != cx.text_params
    }) {
        let painter = Painter {
            fill: None,
            dc: &res.recorder,
            brush: &res.brush,
            res,
            transform: Matrix3x2::identity(),
            scale,
            px: 1.0 / scale,
        };
        // SAFETY: COM calls on live objects; the recorder's BeginDraw is
        // closed by its EndDraw and its target unset.
        let made = unsafe {
            (|| -> windows::core::Result<ID2D1Effect> {
                let list = res.recorder.CreateCommandList()?;
                res.recorder.SetTarget(&list);
                res.recorder.SetTextRenderingParams(cx.text_params.as_ref());
                res.recorder.BeginDraw();
                res.recorder.SetTransform(&Matrix3x2::identity());
                painter.paint(
                    &drawn.text,
                    layout,
                    drawn.content.origin.x.0,
                    drawn.content.origin.y.0,
                    Some(Color::BLACK),
                );
                let ended = res.recorder.EndDraw(None, None);
                res.recorder.SetTarget(None);
                ended?;
                list.Close()?;
                let effect = cx.dc.CreateEffect(&CLSID_D2D1Shadow)?;
                effect.SetInput(0, &list, true);
                // CSS blur radii are twice the standard deviation.
                let sigma = shadow.radius.0 / 2.0;
                effect.SetValue(
                    D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32,
                    D2D1_PROPERTY_TYPE_FLOAT,
                    &sigma.to_le_bytes(),
                )?;
                let D2D1_COLOR_F { r, g, b, a } = crate::render::color_f(shadow.color);
                let mut bytes = [0u8; 16];
                for (i, v) in [r, g, b, a].into_iter().enumerate() {
                    bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
                effect.SetValue(
                    D2D1_SHADOW_PROP_COLOR.0 as u32,
                    D2D1_PROPERTY_TYPE_VECTOR4,
                    &bytes,
                )?;
                Ok(effect)
            })()
        };
        match made {
            Ok(effect) => {
                *cache = Some(CachedShadow {
                    generation,
                    scale,
                    text_params: cx.text_params.clone(),
                    effect,
                });
            }
            Err(err) => {
                log::debug!("text: no shadow: {err}");
                return;
            }
        }
    }
    let Some(cached) = &*cache else { return };
    // SAFETY: COM calls between BeginDraw and EndDraw.
    unsafe {
        if let Ok(output) = cached.effect.GetOutput() {
            cx.dc.DrawImage(
                &output,
                Some(&Vector2 {
                    X: shadow.offset_x.0,
                    Y: shadow.offset_y.0,
                }),
                None,
                D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1_COMPOSITE_MODE_SOURCE_OVER,
            );
        }
    }
}

/// The first rectangle (view coordinates: x, y, width, height) the
/// characters `start..end` of the text view with `state` cover (the test
/// agent's spans).
#[cfg(feature = "dev")]
pub(crate) fn range_rect(state: &ViewState, start: u32, end: u32) -> Option<(f32, f32, f32, f32)> {
    let drawn = state.text.as_ref()?;
    let layout = drawn.layout.downcast::<WinLayout>()?;
    let (cx, cy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
    let mut first = None;
    layout.range_rects((start, end), |x, y, w, h| {
        first.get_or_insert((cx + x, cy + y, w, h));
    });
    first
}

/// The box (view coordinates) around the rectangles the characters
/// `start..end` of the text view with `state` cover (a selectable view's
/// selection).
pub(crate) fn range_bounds(state: &ViewState, start: u32, end: u32) -> Option<Bounds<Points>> {
    let drawn = state.text.as_ref()?;
    let layout = drawn.layout.downcast::<WinLayout>()?;
    let (cx, cy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
    let mut out: Option<Bounds<Points>> = None;
    layout.range_rects((start, end), |x, y, w, h| {
        let line = crate::geom::rect(cx + x, cy + y, w, h);
        out = Some(out.map_or(line, |b| b.union(&line)));
    });
    out
}

/// The UTF-16 offset of the character at `(x, y)` (view coordinates), if
/// any (presses on nested text links).
pub(crate) fn char_at(state: &ViewState, x: f32, y: f32) -> Option<u32> {
    let drawn = state.text.as_ref()?;
    let layout = drawn.layout.downcast::<WinLayout>()?;
    layout.char_at(x - drawn.content.origin.x.0, y - drawn.content.origin.y.0)
}

/// The caret position (UTF-16 offset) nearest `(x, y)` (view
/// coordinates) in a text view's layout (selectable views).
pub(crate) fn caret_at(state: &ViewState, x: f32, y: f32) -> Option<u32> {
    let drawn = state.text.as_ref()?;
    let layout = drawn.layout.downcast::<WinLayout>()?;
    let (x, y) = (x - drawn.content.origin.x.0, y - drawn.content.origin.y.0);
    Some(layout.hit_test(x, y).offset)
}

// --- Selection ----------------------------------------------------------------------

/// How far (points) the mouse moves on selectable text before a drag
/// selects: past input's press slop where the press would fire (a link, an
/// `onPress`), so a click never does both.
const SELECT_SLOP: f32 = 3.0;
/// The same over a press target.
const SELECT_SLOP_PRESS: f32 = 10.0;

/// What a drag extends the selection by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Unit {
    #[default]
    Char,
    Word,
    Paragraph,
}

/// The range selection of a selectable text view, desktop style: a mouse
/// drag selects characters, a double click words and a triple click the
/// paragraph (and drags on by them), Shift+click extends, Ctrl+C copies,
/// Ctrl+A selects all, Escape or a press anywhere else clears. Offsets are
/// UTF-16, as the layout's glyph clusters.
#[derive(Default)]
pub(crate) struct Selection {
    /// The selected range (`start < end`).
    range: Cell<Option<(u32, u32)>>,
    /// The range a drag started from (a caret, the word or paragraph
    /// pressed), which stays selected while it extends.
    anchor: Cell<(u32, u32)>,
    unit: Cell<Unit>,
    /// Where the button went down, while it is down.
    down: Cell<Option<(f32, f32)>>,
    /// The pressed button moved far enough to select.
    dragging: Cell<bool>,
    /// The press began over a press target (links, `onPress`).
    over_press: Cell<bool>,
}

thread_local! {
    /// The view whose text has a selection, with its surface's key: one
    /// at a time, as on desktops.
    static SELECTED: RefCell<Option<(u64, NshView)>> = const { RefCell::new(None) };
}

/// The selection of `view`'s text, if it is selectable.
fn view_selection(view: &NshView) -> Option<Rc<Selection>> {
    view.state().text.as_ref()?.selection.clone()
}

/// `view` no longer has selectable text.
fn forget_selected(view: &NshView) {
    SELECTED.with_borrow_mut(|s| {
        if s.as_ref().is_some_and(|(_, v)| v == view) {
            *s = None;
        }
    });
}

/// Symmetric difference of two normalized UTF-16 selection ranges (`a < b`):
/// at most two disjoint half-open ranges whose highlight state flipped.
fn selection_delta(old: Option<(u32, u32)>, new: Option<(u32, u32)>) -> [Option<(u32, u32)>; 2] {
    let old = old.filter(|(a, b)| a < b);
    let new = new.filter(|(a, b)| a < b);
    match (old, new) {
        (None, None) => [None, None],
        (Some(r), None) | (None, Some(r)) => [Some(r), None],
        (Some((a1, b1)), Some((a2, b2))) if b1 <= a2 || b2 <= a1 => {
            [Some((a1, b1)), Some((a2, b2))]
        }
        (Some((a1, b1)), Some((a2, b2))) => {
            let left = (a1 != a2).then(|| (a1.min(a2), a1.max(a2)));
            let right = (b1 != b2).then(|| (b1.min(b2), b1.max(b2)));
            [left, right]
        }
    }
}

/// Invalidates only the local highlight rectangles whose selection state
/// changed between `old` and `new`, falling back to `view.changed()` when a
/// narrow rect cannot be trusted (no `WinLayout`, filters/effects, shader, or
/// popup).
fn invalidate_selection_delta(view: &NshView, old: Option<(u32, u32)>, new: Option<(u32, u32)>) {
    let deltas = selection_delta(old, new);
    if deltas[0].is_none() && deltas[1].is_none() {
        return;
    }
    let mut rects = [None; 2];
    let fallback = {
        let state = view.state();
        if state.style.effects.is_some() || state.shader.is_some() || view.in_popup() {
            true
        } else if let Some(drawn) = &state.text
            && let Some(layout) = drawn.layout.downcast::<WinLayout>()
        {
            let (ox, oy) = (drawn.content.origin.x.0, drawn.content.origin.y.0);
            // Margin covers the 0.5 pt span-merge bridge in `range_rects` and
            // subpixel AA along highlight edges at any DPI scale.
            const MARGIN: f32 = 2.0;
            let clip = state.clips();
            let (vw, vh) = (state.frame.size.width.0, state.frame.size.height.0);
            for (slot, delta) in rects.iter_mut().zip(deltas) {
                let Some((da, db)) = delta else { continue };
                let mut bounds: Option<(f32, f32, f32, f32)> = None;
                for shown in drawn.text.visible_ranges(da..db) {
                    layout.range_rects((shown.start, shown.end), |x, y, w, h| {
                        let (l, t, r, b) = (ox + x, oy + y, ox + x + w, oy + y + h);
                        bounds = Some(match bounds {
                            Some((bl, bt, br, bb)) => (bl.min(l), bt.min(t), br.max(r), bb.max(b)),
                            None => (l, t, r, b),
                        });
                    });
                }
                if let Some((l, t, r, b)) = bounds {
                    let mut l = l - MARGIN;
                    let mut t = t - MARGIN;
                    let mut r = r + MARGIN;
                    let mut b = b + MARGIN;
                    if clip {
                        l = l.max(0.0);
                        t = t.max(0.0);
                        r = r.min(vw);
                        b = b.min(vh);
                    }
                    if r > l && b > t {
                        *slot = Some(crate::geom::rect(l, t, r - l, b - t));
                    }
                }
            }
            false
        } else {
            true
        }
    };
    if fallback {
        view.changed();
        return;
    }
    match rects {
        [Some(a), Some(b)] => {
            // Merge overlapping or vertically adjacent delta bands into one
            // dirty rect so flip-sequential partial frames keep a single clip.
            if a.top().0 <= b.bottom().0 + 2.0 && b.top().0 <= a.bottom().0 + 2.0 {
                view.changed_rect(a.union(&b));
            } else {
                view.changed_rect(a);
                view.changed_rect(b);
            }
        }
        [Some(r), None] | [None, Some(r)] => view.changed_rect(r),
        [None, None] => {}
    }
}

/// Updates the selectable-view highlight range on `view` and invalidates only
/// the changed selection band.
pub(crate) fn set_area_range(view: &NshView, range: Option<(u32, u32)>) {
    let range = range.filter(|(a, b)| a < b);
    let old = {
        let state = view.state();
        let Some(drawn) = &state.text else {
            return;
        };
        let prev = drawn.area_range.replace(range);
        if prev == range {
            return;
        }
        prev
    };
    invalidate_selection_delta(view, old, range);
}

/// Sets `view`'s selection (`None` or empty clears it).
fn select(surface: u64, view: &NshView, range: Option<(u32, u32)>) {
    let Some(s) = view_selection(view) else {
        return;
    };
    let range = range.filter(|(a, b)| a < b);
    let old = s.range.replace(range);
    if old == range {
        return;
    }
    invalidate_selection_delta(view, old, range);
    if range.is_some() {
        // One selection at a time, a selectable view's too.
        crate::selectable_view::clear();
    }
    let previous = SELECTED.with_borrow_mut(|selected| match range {
        Some(_) => selected.replace((surface, view.clone())),
        None => {
            if selected.as_ref().is_some_and(|(_, v)| v == view) {
                *selected = None;
            }
            None
        }
    });
    // One selection at a time.
    if let Some((_, other)) = previous
        && other != *view
        && let Some(s) = view_selection(&other)
        && let Some(prev_other) = s.range.take()
    {
        invalidate_selection_delta(&other, Some(prev_other), None);
    }
}

/// Clears the selection of a single text, if any (a selectable view
/// selects).
pub(crate) fn clear_selected() {
    let selected = SELECTED.with_borrow(|s| s.clone());
    if let Some((key, view)) = selected {
        select(key, &view, None);
    }
}

/// Drops any TLS selection owned by `surface_key` when that surface stops or
/// drops so a removed text view (and its cached D2D shadow effect) cannot
/// outlive its surface.
pub(crate) fn clear_selected_for(surface_key: u64) {
    let removed = SELECTED
        .try_with(|s| {
            let mut slot = s.borrow_mut();
            if slot.as_ref().is_some_and(|(k, _)| *k == surface_key) {
                slot.take()
            } else {
                None
            }
        })
        .ok()
        .flatten();
    if let Some((_, view)) = removed
        && let Some(sel) = view_selection(&view)
    {
        sel.range.take();
    }
}

/// True when the text can be selected (`selectable`).
pub(crate) fn selectable(state: &ViewState) -> bool {
    state.text.as_ref().is_some_and(|t| t.text.is_selectable())
}

/// A press anywhere in the window at `(x, y)` (root coordinates), before
/// the views get it: clears a selection the press is not on.
pub(crate) fn window_pressed(surface: &crate::surface::Surface, x: f32, y: f32) {
    let Some(view) = SELECTED.with_borrow(|s| {
        s.as_ref()
            .filter(|(key, _)| *key == surface.key())
            .map(|(_, v)| v.clone())
    }) else {
        return;
    };
    let inside = crate::navigation::in_input_scope(surface, &view)
        && view
            .to_root()
            .and_then(|m| m.unproject(x, y))
            .is_some_and(|(lx, ly)| {
                let s = view.state();
                lx >= 0.0 && ly >= 0.0 && lx < s.frame.size.width.0 && ly < s.frame.size.height.0
            });
    if !inside {
        select(surface.key(), &view, None);
    }
}

/// A pointer event on selectable text `view` (selecting with the mouse;
/// view coordinates); true when handled. A press over a link or a view
/// with press listeners is left to them (false) and only selects once
/// dragged past a larger slop.
pub(crate) fn pointer(
    surface: &std::rc::Rc<crate::surface::Surface>,
    view: &NshView,
    event: &crate::view::ItemPointer,
) -> bool {
    use crate::input::PointerKind;
    let Some(s) = view_selection(view) else {
        return false;
    };
    let key = surface.key();
    match event.kind {
        PointerKind::Down => {
            s.down.set(Some((event.x, event.y)));
            pressed(
                key,
                view,
                &s,
                event.clicks,
                event.x,
                event.y,
                event.modifiers.shift,
            );
            !s.over_press.get()
        }
        PointerKind::Move => {
            let Some((x0, y0)) = s.down.get() else {
                return false;
            };
            dragged(key, view, &s, event.x - x0, event.y - y0, event.x, event.y);
            s.dragging.get()
        }
        PointerKind::Up | PointerKind::Cancel => {
            s.down.take().is_some() && s.dragging.replace(false)
        }
        PointerKind::Leave => false,
    }
}

/// A press of the primary button (`clicks`: the click count).
fn pressed(key: u64, view: &NshView, s: &Selection, clicks: u32, x: f32, y: f32, shift: bool) {
    let (caret, char_index, text, over_press) = {
        let state = view.state();
        let Some(drawn) = &state.text else { return };
        let Some(layout) = drawn.layout.downcast::<WinLayout>() else {
            return;
        };
        let (lx, ly) = (x - drawn.content.origin.x.0, y - drawn.content.origin.y.0);
        let char_index = layout.char_at(lx, ly);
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
            select(
                key,
                view,
                Some(extend(&text.text, anchor, caret, Unit::Char)),
            );
        }
        0 | 1 => {
            s.anchor.set((caret, caret));
            s.unit.set(Unit::Char);
            s.dragging.set(false);
            select(key, view, None);
        }
        n => {
            let unit = if n == 2 { Unit::Word } else { Unit::Paragraph };
            let range = unit_at(&text.text, at, unit);
            s.anchor.set(range);
            s.unit.set(unit);
            s.dragging.set(true);
            select(key, view, Some(range));
        }
    }
}

/// The pressed mouse moved by `(dx, dy)` to `(x, y)` (view coordinates).
fn dragged(key: u64, view: &NshView, s: &Selection, dx: f32, dy: f32, x: f32, y: f32) {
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
        let Some(layout) = drawn.layout.downcast::<WinLayout>() else {
            return;
        };
        // Above the text its start, below it its end, as a browser selects
        // when the pointer leaves a text up or down; beside it, on the
        // nearest line (past a line's end, its end).
        let content = drawn.content;
        let caret = if y < content.top().0 {
            0
        } else if y >= content.bottom().0 {
            drawn.text.text.encode_utf16().count() as u32
        } else {
            layout
                .hit_test(x - content.origin.x.0, y - content.origin.y.0)
                .offset
        };
        extend(&drawn.text.text, s.anchor.get(), caret, s.unit.get())
    };
    select(key, view, Some(range));
}

/// A right click on selectable text `view`: Copy (its selection) and
/// Select All.
pub(crate) fn context_menu(surface: &Rc<crate::surface::Surface>, view: &NshView) {
    use nsh_core::desktop::MenuRole;

    use crate::chrome::LocalItem;
    let selected = selected_text(view).is_some_and(|t| !t.is_empty());
    let (copy, all) = (view.clone(), view.clone());
    let owner = surface.hwnd();
    crate::chrome::popup_actions(
        surface,
        vec![
            LocalItem::Item {
                role: Some(MenuRole::Copy),
                label: String::new(),
                enabled: selected,
                action: Rc::new(move |_| {
                    if let Some(text) = selected_text(&copy) {
                        crate::system::set_clipboard_text(owner, &text);
                    }
                }),
            },
            LocalItem::Item {
                role: Some(MenuRole::SelectAll),
                label: String::new(),
                enabled: true,
                action: Rc::new(move |s| {
                    let len = all.state().text.as_ref().map_or(0, |t| t.text.len_utf16());
                    select(s.key(), &all, Some((0, len)));
                }),
            },
        ],
    );
}

/// The selected text of `view` as a copy gives it
/// ([`nsh_core::AttributedText::copied_text`]).
fn selected_text(view: &NshView) -> Option<String> {
    let (a, b) = view_selection(view)?.range.get()?;
    let state = view.state();
    Some(state.text.as_ref()?.text.copied_text(a..b)).filter(|t| !t.is_empty())
}

/// True when a text of `surface`'s active window and modal scope has a
/// selection, which [`key`] copies.
pub(crate) fn has_selection(surface: &crate::surface::Surface) -> bool {
    SELECTED.with_borrow(|s| {
        s.as_ref().is_some_and(|(key, v)| {
            *key == surface.key() && crate::navigation::in_input_scope(surface, v)
        })
    })
}

/// Keys for the text selection (Ctrl+C, Ctrl+A, Escape); true when
/// handled.
pub(crate) fn key(
    surface: &std::rc::Rc<crate::surface::Surface>,
    event: &crate::input::KeyEvent,
) -> bool {
    const VK_A: u16 = 0x41;
    const VK_C: u16 = 0x43;
    const VK_INSERT: u16 = 0x2D;
    const VK_ESCAPE: u16 = 0x1B;
    if !event.down {
        return false;
    }
    let Some(view) = SELECTED.with_borrow(|s| {
        s.as_ref()
            .filter(|(key, v)| {
                *key == surface.key() && crate::navigation::in_input_scope(surface, v)
            })
            .map(|(_, v)| v.clone())
    }) else {
        return false;
    };
    let m = event.modifiers;
    let ctrl = m.ctrl && !m.alt && !m.shift && !m.meta;
    // Unmatched Ctrl+Shift+C is routed here by keymap::key for terminal-style copy.
    let copy_c = m.ctrl && !m.alt && !m.meta;
    let plain = !m.ctrl && !m.alt && !m.shift && !m.meta;
    match event.vk {
        VK_C if copy_c => {
            if let Some(text) = selected_text(&view) {
                crate::system::set_clipboard_text(surface.hwnd(), &text);
            }
        }
        VK_INSERT if ctrl => {
            if let Some(text) = selected_text(&view) {
                crate::system::set_clipboard_text(surface.hwnd(), &text);
            }
        }
        VK_A if ctrl => {
            let len = view.state().text.as_ref().map_or(0, |t| t.text.len_utf16());
            select(surface.key(), &view, Some((0, len)));
        }
        VK_ESCAPE if plain => select(surface.key(), &view, None),
        _ => return false,
    }
    true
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

impl WinLayout {
    /// The glyphs of `line` with their left edge and advance (content
    /// coordinates), cluster offset and whether their run is right to
    /// left.
    fn line_glyphs<'a>(&'a self, line: &Line) -> impl Iterator<Item = Stop> + 'a {
        self.runs
            .get(line.runs.clone())
            .unwrap_or_default()
            .iter()
            .flat_map(|run| {
                let (rtl, sign) = (run.rtl(), run.sign);
                run.boxes().map(move |(x, width, index)| Stop {
                    x,
                    width,
                    index,
                    rtl,
                    sign,
                })
            })
    }

    /// The glyphs and the attachments of `line`: what a caret sits next to.
    fn line_stops<'a>(&'a self, line: &Line) -> impl Iterator<Item = Stop> + 'a {
        let (start, end) = (line.info.start, line.info.end);
        let objects = self
            .inline
            .iter()
            .filter(move |o| o.index >= start && o.index < end)
            .map(|o| Stop {
                x: o.x,
                width: o.width,
                index: o.index,
                rtl: false,
                sign: false,
            });
        self.line_glyphs(line).chain(objects)
    }

    /// The line at height `y`, if any.
    fn line_at(&self, y: f32) -> Option<&Line> {
        self.lines
            .iter()
            .find(|l| y >= l.info.y.0 && y < (l.info.y + l.info.height).0)
    }

    /// The UTF-16 offset of the character at `(x, y)` (content
    /// coordinates).
    fn char_at(&self, x: f32, y: f32) -> Option<u32> {
        let line = self.line_at(y)?;
        self.line_glyphs(line)
            .find(|s| x >= s.x && x < s.x + s.width)
            .map(|s| s.index)
    }

    /// The caret position (UTF-16 offset) nearest `(x, y)` in content
    /// coordinates: on the line at that height (the first above the text,
    /// the last below it), at the cluster edge nearest x. A hit that ends
    /// a soft-wrapped line is its end, [`Affinity::Upstream`].
    fn hit_test(&self, x: f32, y: f32) -> TextPosition {
        let Some(k) = self
            .lines
            .iter()
            .position(|l| y < (l.info.y + l.info.height).0)
            .or_else(|| self.lines.len().checked_sub(1))
        else {
            return TextPosition::default();
        };
        let Some(line) = self.lines.get(k) else {
            return TextPosition::default();
        };
        // Distance, the cluster, the caret goes after it.
        let mut best: Option<(f32, u32, bool)> = None;
        for s in self.line_stops(line) {
            for (edge, right) in [(s.x, false), (s.x + s.width, true)] {
                let d = (x - edge).abs();
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, s.index, right != s.rtl));
                }
            }
        }
        let offset = match best {
            None => line.info.start,
            Some((_, index, false)) => index,
            Some((_, index, true)) => self
                .line_stops(line)
                .map(|s| s.index)
                .filter(|&i| i > index)
                .min()
                .unwrap_or(line.info.end),
        };
        // A hard break leaves a gap before the next line's start: only a
        // soft wrap has the offset on both lines.
        let wrapped = offset == line.info.end
            && self
                .lines
                .get(k.saturating_add(1))
                .is_some_and(|next| next.info.start == offset);
        let affinity = if wrapped {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        TextPosition::new(offset, affinity)
    }

    /// The line a caret at `position` is on (the rule of
    /// [`TextPosition::line`], without copying the lines out).
    fn line_of(&self, position: TextPosition) -> Option<&Line> {
        let i = position.line_in(self.lines.iter().map(|l| l.info.start..l.info.end))?;
        self.lines.get(i)
    }

    /// The x (content coordinates) of the caret at `offset` on `line`: the
    /// leading edge of the cluster that starts there (the one it is in,
    /// when inside one), the trailing edge of the last one at the line's end.
    fn caret_x(&self, line: &Line, offset: u32) -> f32 {
        let cluster = self
            .line_stops(line)
            .map(|s| s.index)
            .filter(|&i| i <= offset)
            .max()
            .or_else(|| self.line_stops(line).map(|s| s.index).min());
        let Some(cluster) = cluster else {
            return line.info.x.0;
        };
        let trailing = cluster < offset && offset >= line.info.end;
        let mut edge: Option<f32> = None;
        // A cluster can have several glyphs: the outermost edge of them.
        for s in self.line_stops(line).filter(|s| s.index == cluster) {
            let right = trailing != s.rtl;
            let e = if right { s.x + s.width } else { s.x };
            edge = Some(edge.map_or(e, |p| if right { p.max(e) } else { p.min(e) }));
        }
        edge.unwrap_or(line.info.x.0)
    }

    /// The caret at `position` (content coordinates): zero wide, as high as
    /// its line. `None` when there are no lines.
    fn caret_rect(&self, position: TextPosition) -> Option<Bounds<Points>> {
        let line = self.line_of(position)?;
        Some(Bounds::new(
            nsh_core::geometry::point(Points(self.caret_x(line, position.offset)), line.info.y),
            nsh_core::geometry::size(Points(0.0), line.info.height),
        ))
    }

    /// Calls `f(x, y, width, height, radius, color)` with the boxes
    /// (content coordinates) of the span backgrounds of `text`.
    #[cfg(test)]
    fn background_rects(
        &self,
        text: &AttributedText,
        f: impl FnMut(f32, f32, f32, f32, f32, Color),
    ) {
        self.background_rects_clipped(text, 0.0, None, f);
    }

    /// Calls `f(x, y, width, height, radius, color)` with the boxes
    /// (content coordinates) of the span backgrounds of `text`, skipping
    /// lines outside `y_clip` (view coordinates, shifted by `oy`).
    fn background_rects_clipped(
        &self,
        text: &AttributedText,
        oy: f32,
        y_clip: Option<&YClip>,
        mut f: impl FnMut(f32, f32, f32, f32, f32, Color),
    ) {
        let mut pieces = Vec::new();
        for line in &self.lines {
            if let Some(clip) = y_clip
                && !clip.intersects(oy + line.ink_y.0 - 2.0, oy + line.ink_y.1 + 2.0)
            {
                continue;
            }
            let runs = &self.runs[line.runs.clone()];
            if runs.is_empty() {
                continue;
            }
            let baseline = (line.info.y + line.info.ascender).0;
            pieces.clear();
            for run in runs {
                let (ascent, descent) = run.font.extents;
                let shift = baseline - run.baseline;
                pieces.extend(run.boxes().map(|(x, width, index)| nsh_core::LinePiece {
                    x: Points(x),
                    width: Points(width),
                    background: text.background_at(index),
                    ascent: Points(ascent + shift),
                    descent: Points(descent - shift),
                }));
            }
            // Attachments hold no glyphs: their room (a span's padding
            // too) is in the background of their span.
            let range = line.info.start..line.info.end;
            pieces.extend(
                self.inline
                    .iter()
                    .filter(|a| range.contains(&a.index))
                    .map(|a| {
                        let shift = text
                            .span_at(a.index)
                            .map_or(0.0, |s| s.style.baseline_shift.0);
                        nsh_core::LinePiece {
                            x: Points(a.x),
                            width: Points(a.width),
                            background: text.background_at(a.index),
                            ascent: Points(shift),
                            descent: Points(-shift),
                        }
                    }),
            );
            pieces.sort_by(|a, b| a.x.0.total_cmp(&b.x.0));
            let clip = (line.info.x, line.info.x + line.info.width);
            nsh_core::BackgroundBox::join(pieces.iter().copied(), clip, |b| {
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

    /// Calls `f(x, y, width, height)` with the rectangles (content
    /// coordinates) that highlight the characters of `range`: per line,
    /// the spans of selected glyphs and attachments, line high. The
    /// trimming ellipsis is never selected.
    fn range_rects(&self, range: (u32, u32), f: impl FnMut(f32, f32, f32, f32)) {
        self.range_rects_clipped(range, 0.0, None, f);
    }

    /// [`Self::range_rects`] skipping lines whose UTF-16 stop span does not
    /// intersect `a..b` or whose vertical box lies outside `y_clip`.
    fn range_rects_clipped(
        &self,
        (a, b): (u32, u32),
        oy: f32,
        y_clip: Option<&YClip>,
        mut f: impl FnMut(f32, f32, f32, f32),
    ) {
        if a >= b {
            return;
        }
        let mut spans: Vec<(f32, f32)> = Vec::new();
        for line in &self.lines {
            if line.stop_range.end <= a || line.stop_range.start >= b {
                continue;
            }
            let (y, h) = (line.info.y.0, line.info.height.0);
            if let Some(clip) = y_clip
                && !clip.intersects(oy + y - 2.0, oy + y + h + 2.0)
            {
                continue;
            }
            #[cfg(test)]
            RANGE_RECT_LINES.with(|n| n.set(n.get() + 1));
            spans.clear();
            for s in self.line_stops(line) {
                if !s.sign && s.index >= a && s.index < b {
                    spans.push((s.x, s.x + s.width));
                }
            }
            spans.sort_by(|p, q| p.0.total_cmp(&q.0));
            let mut current: Option<(f32, f32)> = None;
            for &(x0, x1) in &spans {
                current = match current {
                    Some((c0, c1)) if x0 <= c1 + 0.5 => Some((c0, c1.max(x1))),
                    Some((c0, c1)) => {
                        f(c0, y, c1 - c0, h);
                        Some((x0, x1))
                    }
                    None => Some((x0, x1)),
                };
            }
            if let Some((c0, c1)) = current {
                f(c0, y, c1 - c0, h);
            }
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
fn font_family_names<'a>(font: &skrifa::FontRef<'a>) -> impl Iterator<Item = String> + 'a {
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
thread_local! {
    static LINES_DRAWN: Cell<usize> = const { Cell::new(0) };
    static RANGE_RECT_LINES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn lines_drawn_count() -> usize {
    LINES_DRAWN.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn range_rect_lines_count() -> usize {
    RANGE_RECT_LINES.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn reset_draw_counts() {
    LINES_DRAWN.with(|n| n.set(0));
    RANGE_RECT_LINES.with(|n| n.set(0));
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::DirectWrite::IDWriteFontFace3;

    use super::*;

    /// #6452: Simplified Chinese characters a Japanese face has no glyph
    /// for map to the fallback, as Text draws them; the rest stays in the
    /// field's face.
    #[test]
    fn fallback_faces_cover_what_the_first_face_lacks() {
        let family = resolve_family(Some("'MS Gothic', sans-serif"), 400, false);
        if family.gdi_name != "MS Gothic" {
            eprintln!("MS Gothic is not installed: skipped");
            return;
        }
        // 请 (U+8BF7) is not in JIS; 我 is.
        let text: Vec<u16> = "a请b我".encode_utf16().collect();
        let runs = fallback_faces(&text, &family, 400, false, "zh-CN");
        assert_eq!(runs.len(), 1, "{runs:?}");
        let (start, len, face) = &runs[0];
        assert_eq!((*start, *len), (1, 1), "{runs:?}");
        assert_ne!(face, "MS Gothic");
        assert!(fallback_faces(&[0x61, 0x62], &family, 400, false, "").is_empty());
    }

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
    }

    fn text(parts: &[(&str, ResolvedTextStyle)]) -> AttributedText {
        let mut t = AttributedText::default();
        for (s, style) in parts {
            t.push(s, *style);
        }
        t
    }

    fn engine() -> DWriteTextEngine {
        DWriteTextEngine::new(ui_family())
    }

    fn plain(size: f32) -> ResolvedTextStyle {
        ResolvedTextStyle {
            font_size: px(size),
            ..Default::default()
        }
    }

    fn layout_of(
        engine: &DWriteTextEngine,
        t: &AttributedText,
        width: Option<f32>,
    ) -> (Size<Points>, TextLayout) {
        let prepared = engine.prepare(t);
        let size = engine.measure(&prepared, width.map(px));
        (size, engine.layout(&prepared, size))
    }

    /// The text a layout draws, by its glyphs' cluster offsets.
    fn drawn(t: &AttributedText, layout: &TextLayout) -> String {
        let l = layout.downcast::<WinLayout>().unwrap();
        let units: Vec<u16> = t.text.encode_utf16().collect();
        let mut seen = Vec::new();
        for run in &l.runs {
            for &i in run.indices.iter() {
                if seen.last() != Some(&i) {
                    seen.push(i);
                }
            }
        }
        seen.iter()
            .filter_map(|&i| units.get(i as usize))
            .map(|&u| char::from_u32(u32::from(u)).unwrap_or('?'))
            .collect()
    }

    /// An end ellipsis follows no whitespace on any backend (#4681).
    /// When DirectWrite's character trimming lands after a space on an
    /// unwrapped single line ("for the catalogue …"), `layout_inner` strips
    /// the trailing whitespace before the trimming sign and closes the gap;
    /// this holds it to the rule at every width, whichever way the text is
    /// aligned.
    #[test]
    fn an_end_ellipsis_follows_no_whitespace() {
        let engine = engine();
        let source = "Cache layer for the catalogue service and the details of it";
        let units: Vec<u16> = source.encode_utf16().collect();
        let mut cut = 0;
        for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
            for max_lines in [1, 2] {
                for half in 60..=500 {
                    let width = half as f32 / 2.0;
                    let mut t = text(&[(source, plain(15.0))]);
                    t.max_lines = max_lines;
                    t.ellipsize = EllipsizeMode::Tail;
                    t.align = align;
                    let (_, layout) = layout_of(&engine, &t, Some(width));
                    let l = layout.downcast::<WinLayout>().unwrap();
                    let at = format!("{align:?}, {max_lines} lines, {width}px");
                    let Some(line) = l.lines.last() else {
                        continue;
                    };
                    let runs = &l.runs[line.runs.clone()];
                    let Some(sign) = runs.iter().find(|r| r.sign) else {
                        // It fits.
                        continue;
                    };
                    cut += 1;
                    // The last character shown, by its glyphs' clusters.
                    let shown = runs
                        .iter()
                        .filter(|r| !r.sign)
                        .flat_map(|r| r.indices.iter().copied())
                        .max()
                        .expect(&at);
                    let c = char::from_u32(u32::from(units[shown as usize])).unwrap();
                    assert!(!c.is_whitespace(), "{at}: the ellipsis follows {c:?}");
                    // The sign stands against the shown text.
                    let ink_end = runs
                        .iter()
                        .filter(|r| !r.sign)
                        .map(|r| r.left() + r.width())
                        .fold(f32::MIN, f32::max);
                    let gap = sign.left() - ink_end;
                    assert!(gap.abs() < 1.0, "{at}: a gap of {gap}px before the sign");
                }
            }
        }
        assert!(cut >= 20, "{cut} cut lines: the widths prove nothing");
    }

    #[test]
    fn families() {
        assert_eq!(family_names(r#"'A\\B', 'A\"B'"#, "X"), [r"A\B", "A\"B"]);
        assert_eq!(family_names("Inter", "Segoe UI"), ["Inter"]);
        assert_eq!(family_names("system-ui", "Segoe UI"), ["Segoe UI"]);
        assert_eq!(family_names("ui-monospace", "X"), ["Consolas"]);
        assert_eq!(
            family_names("\"Fira Code\", ui-monospace, monospace", "X"),
            ["Fira Code", "Consolas", "Consolas"]
        );
        assert_eq!(family_names(" , ", "X"), ["X"]);
        assert_eq!(
            family_names("'ACME, Inc', \"serif\"", "X"),
            ["ACME, Inc", "serif"]
        );
        assert_eq!(alias("Menlo"), Some("Consolas"));
    }

    #[test]
    fn windows_ui_family_prefers_segoe_for_default_and_cjk_locales() {
        let win11 = |name: &str| matches!(name, "Segoe UI Variable Text" | "Segoe UI");
        let win10 = |name: &str| name == "Segoe UI";
        let none = |_: &str| false;

        // CJK locales promote onto Segoe UI Variable Text (Win11) / Segoe UI (Win10).
        assert_eq!(
            preferred_ui_family(Some("Microsoft YaHei UI"), win11),
            "Segoe UI Variable Text"
        );
        assert_eq!(
            preferred_ui_family(Some("Microsoft YaHei UI"), win10),
            "Segoe UI"
        );
        assert_eq!(
            preferred_ui_family(Some("Microsoft JhengHei UI"), win11),
            "Segoe UI Variable Text"
        );
        assert_eq!(preferred_ui_family(Some("Yu Gothic UI"), win10), "Segoe UI");
        assert_eq!(
            preferred_ui_family(Some("Malgun Gothic"), win10),
            "Segoe UI"
        );
        // Default English Segoe UI upgrades to Segoe UI Variable Text on Win11.
        assert_eq!(
            preferred_ui_family(Some("Segoe UI"), win11),
            "Segoe UI Variable Text"
        );
        assert_eq!(preferred_ui_family(Some("Segoe UI"), win10), "Segoe UI");
        // Missing message font falls back to Segoe UI family.
        assert_eq!(preferred_ui_family(None, win11), "Segoe UI Variable Text");
        assert_eq!(preferred_ui_family(None, none), "Segoe UI");
        // Explicit custom system message fonts are preserved verbatim.
        assert_eq!(preferred_ui_family(Some("Inter"), win11), "Inter");
    }

    #[test]
    fn promoted_segoe_ui_family_falls_back_to_real_cjk_glyphs() {
        let mut system = None;
        // SAFETY: COM call on the shared DirectWrite factory with a local out value.
        let _ = unsafe { crate::gfx::dwrite().GetSystemFontCollection(&mut system, false) };
        let ui = preferred_ui_family(Some("Microsoft YaHei UI"), |name| {
            system_has_family(system.as_ref(), name)
        });
        assert!(
            matches!(ui.as_str(), "Segoe UI Variable Text" | "Segoe UI"),
            "expected Segoe UI family when installed, got {ui}"
        );
        let engine = DWriteTextEngine::new(ui.into());
        let style = ResolvedTextStyle {
            font_size: px(16.0),
            font_weight: 600,
            ..Default::default()
        };
        let face = engine.face(&style);
        assert!(
            matches!(
                face.name.to_string().as_str(),
                "Segoe UI Variable Text" | "Segoe UI"
            ),
            "expected Segoe UI face, got {}",
            face.name
        );
        // Leave fallback as None so DirectWrite's locale-aware system fallback handles CJK and emoji.
        assert!(face.fallback.is_none());

        for (locale, sample) in [
            ("zh-CN", "Settings 设置 · 1234"),
            ("ja-JP", "Settings 設定 · 1234"),
        ] {
            let mut mixed = text(&[(sample, style)]);
            mixed.locale = nsh_core::platform::Locale::parse(locale);
            let (_, layout) = layout_of(&engine, &mixed, None);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert!(
                l.runs.len() >= 2,
                "expected Latin + CJK fallback runs for {locale}, got {}",
                l.runs.len()
            );
            assert!(
                l.runs
                    .iter()
                    .flat_map(|r| r.glyphs.iter())
                    .all(|&glyph| glyph != 0),
                "unexpected .notdef glyph in {locale} layout"
            );
            assert_eq!(drawn(&mixed, &layout), sample);
        }
    }

    #[test]
    fn directions() {
        let u16s = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(paragraph_strong_rtl(&u16s("123 hello")), Some(false));
        assert_eq!(paragraph_strong_rtl(&u16s("123 שלום")), Some(true));
        assert_eq!(paragraph_strong_rtl(&u16s("مرحبا hello")), Some(true));
        assert_eq!(paragraph_strong_rtl(&u16s("123 !")), None);
        // UAX #9 P2: skip LRI/RLI/FSI..PDI isolates and unpaired surrogates.
        assert_eq!(
            paragraph_strong_rtl(&u16s("\u{2067}Hello\u{2069} مرحبا")),
            Some(true)
        );
        assert_eq!(
            paragraph_strong_rtl(&u16s("\u{2067}مرحبا\u{2069} Hello")),
            Some(false)
        );
        assert_eq!(
            paragraph_strong_rtl(&u16s("\u{2066}\u{2067}مرحبا\u{2069} x\u{2069} مرحبا")),
            Some(true)
        );
        assert_eq!(
            paragraph_strong_rtl(&u16s("\u{2068}Hello\u{2069} שלום")),
            Some(true)
        );
        assert_eq!(paragraph_strong_rtl(&u16s("\u{2067}Hello")), None);
        assert_eq!(paragraph_strong_rtl(&u16s("\u{2069}Hello")), Some(false));
        assert_eq!(paragraph_strong_rtl(&[0xD800, 'م' as u16]), Some(true));
        // U+2028 stays within the paragraph; BidiClass::B terminates the scan.
        assert_eq!(
            paragraph_strong_rtl(&u16s("Hello\u{2028}مرحبا")),
            Some(false)
        );
        assert_eq!(
            paragraph_strong_rtl(&u16s("مرحبا\u{2028}Hello")),
            Some(true)
        );
        assert_eq!(paragraph_strong_rtl(&u16s("123\nمرحبا")), None);
        assert_eq!(paragraph_strong_rtl(&u16s("123\u{0085}مرحبا")), None);
    }

    #[test]
    fn per_paragraph_bidi_direction_and_alignment() {
        let engine = engine();
        let box_w = 260.0;
        let sample = "Hello world\nمرحبا بالعالم\nAnother English\nשלום עולם";
        let first_bidi = |l: &WinLayout, k: usize| {
            let line = &l.lines[k];
            l.runs[line.runs.clone()]
                .iter()
                .find(|r| !r.sign)
                .expect("line has a run")
                .bidi
        };

        // Natural direction with Auto alignment in an LTR container.
        let mut t = text(&[(sample, plain(14.0))]);
        t.align = TextAlign::Auto;
        t.writing_direction = None;
        t.rtl = false;
        let p = engine.prepare(&t);
        assert!(p.bidi.is_some());
        let measured = engine.measure(&p, Some(px(box_w)));
        let laid = engine.layout(&p, Size::new(px(box_w), measured.height));
        let l = laid.downcast::<WinLayout>().expect("laid");
        assert_eq!(l.lines.len(), 4);
        for (k, expected_rtl) in [false, true, false, true].into_iter().enumerate() {
            let info = &l.lines[k].info;
            assert_eq!(first_bidi(l, k), u32::from(expected_rtl), "line {k}");
            if expected_rtl {
                assert!(
                    (info.x.0 + info.width.0 - box_w).abs() < 2.0,
                    "line {k}: {info:?}"
                );
            } else {
                assert!(info.x.0 < 2.0, "line {k}: {info:?}");
            }
        }

        // Explicit writing_direction overrides every paragraph on the fast path.
        for forced_rtl in [false, true] {
            let mut t = text(&[(sample, plain(14.0))]);
            t.align = TextAlign::Auto;
            t.writing_direction = Some(forced_rtl);
            t.rtl = false;
            let p = engine.prepare(&t);
            assert!(p.bidi.is_none());
            let measured = engine.measure(&p, Some(px(box_w)));
            let laid = engine.layout(&p, Size::new(px(box_w), measured.height));
            let l = laid.downcast::<WinLayout>().expect("laid");
            assert_eq!(l.lines.len(), 4);
            for (k, line) in l.lines.iter().enumerate() {
                let info = &line.info;
                if forced_rtl {
                    assert!(
                        (info.x.0 + info.width.0 - box_w).abs() < 2.0,
                        "forced rtl line {k}: {info:?}"
                    );
                } else {
                    assert!(info.x.0 < 2.0, "forced ltr line {k}: {info:?}");
                }
            }
        }

        // Explicit physical alignments apply uniformly while keeping per-paragraph bidi levels.
        for align in [TextAlign::Left, TextAlign::Right, TextAlign::Center] {
            let mut t = text(&[(sample, plain(14.0))]);
            t.align = align;
            t.writing_direction = None;
            t.rtl = false;
            let p = engine.prepare(&t);
            assert!(p.bidi.is_some());
            let measured = engine.measure(&p, Some(px(box_w)));
            let laid = engine.layout(&p, Size::new(px(box_w), measured.height));
            let l = laid.downcast::<WinLayout>().expect("laid");
            assert_eq!(l.lines.len(), 4);
            for (k, expected_rtl) in [false, true, false, true].into_iter().enumerate() {
                let info = &l.lines[k].info;
                assert_eq!(
                    first_bidi(l, k),
                    u32::from(expected_rtl),
                    "{align:?} line {k}"
                );
                match align {
                    TextAlign::Left => assert!(info.x.0 < 2.0, "{align:?} line {k}: {info:?}"),
                    TextAlign::Right => assert!(
                        (info.x.0 + info.width.0 - box_w).abs() < 2.0,
                        "{align:?} line {k}: {info:?}"
                    ),
                    TextAlign::Center => assert!(
                        (info.x.0 + info.width.0 / 2.0 - box_w / 2.0).abs() < 2.0,
                        "{align:?} line {k}: {info:?}"
                    ),
                    _ => unreachable!(),
                }
            }
        }

        // Auto alignment in an RTL container aligns all lines right while
        // preserving each paragraph's own reading direction.
        let mut t = text(&[(sample, plain(14.0))]);
        t.align = TextAlign::Auto;
        t.writing_direction = None;
        t.rtl = true;
        let p = engine.prepare(&t);
        assert!(p.bidi.is_some());
        let measured = engine.measure(&p, Some(px(box_w)));
        let laid = engine.layout(&p, Size::new(px(box_w), measured.height));
        let l = laid.downcast::<WinLayout>().expect("laid");
        assert_eq!(l.lines.len(), 4);
        for (k, expected_rtl) in [false, true, false, true].into_iter().enumerate() {
            let info = &l.lines[k].info;
            assert_eq!(
                first_bidi(l, k),
                u32::from(expected_rtl),
                "rtl container line {k}"
            );
            assert!(
                (info.x.0 + info.width.0 - box_w).abs() < 2.0,
                "rtl container line {k}: {info:?}"
            );
        }
    }

    #[test]
    fn per_paragraph_bidi_isolates_neutral_and_line_separator() {
        let engine = engine();
        let box_w = 260.0;

        // Isolates hide the leading opposite-direction word during direction resolution.
        let mut isolated = text(&[(
            "\u{2067}Hello\u{2069} مرحبا\n\u{2067}مرحبا\u{2069} Hello",
            plain(14.0),
        )]);
        isolated.align = TextAlign::Auto;
        let p = engine.prepare(&isolated);
        assert!(p.bidi.is_some());
        let m = engine.measure(&p, Some(px(box_w)));
        let lines = engine.lines(&engine.layout(&p, Size::new(px(box_w), m.height)));
        assert_eq!(lines.len(), 2);
        assert!((lines[0].x.0 + lines[0].width.0 - box_w).abs() < 2.0);
        assert!(lines[1].x.0 < 2.0);

        // Neutral paragraph falls back to container `rtl`.
        let mut neutral_ltr = text(&[("12345\nمرحبا", plain(14.0))]);
        neutral_ltr.align = TextAlign::Auto;
        neutral_ltr.rtl = false;
        let p = engine.prepare(&neutral_ltr);
        assert!(p.bidi.is_some());
        let m = engine.measure(&p, Some(px(box_w)));
        let lines = engine.lines(&engine.layout(&p, Size::new(px(box_w), m.height)));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].x.0 < 2.0);
        assert!((lines[1].x.0 + lines[1].width.0 - box_w).abs() < 2.0);

        let mut neutral_rtl = text(&[("12345\nمرحبا", plain(14.0))]);
        neutral_rtl.align = TextAlign::Auto;
        neutral_rtl.rtl = true;
        let p = engine.prepare(&neutral_rtl);
        assert!(p.bidi.is_none());
        let m = engine.measure(&p, Some(px(box_w)));
        let lines = engine.lines(&engine.layout(&p, Size::new(px(box_w), m.height)));
        assert_eq!(lines.len(), 2);
        assert!((lines[0].x.0 + lines[0].width.0 - box_w).abs() < 2.0);
        assert!((lines[1].x.0 + lines[1].width.0 - box_w).abs() < 2.0);

        // U+2028 splits lines without resetting the paragraph direction.
        let mut line_sep = text(&[("Hello\u{2028}مرحبا\nمرحبا\u{2028}Hello", plain(14.0))]);
        line_sep.align = TextAlign::Auto;
        let p = engine.prepare(&line_sep);
        assert!(p.bidi.is_some());
        let m = engine.measure(&p, Some(px(box_w)));
        let lines = engine.lines(&engine.layout(&p, Size::new(px(box_w), m.height)));
        assert_eq!(lines.len(), 4);
        assert!(lines[0].x.0 < 2.0 && lines[1].x.0 < 2.0, "{lines:?}");
        assert!(
            (lines[2].x.0 + lines[2].width.0 - box_w).abs() < 2.0
                && (lines[3].x.0 + lines[3].width.0 - box_w).abs() < 2.0,
            "{lines:?}"
        );
    }

    #[test]
    fn per_paragraph_bidi_indent() {
        let engine = engine();
        let box_w = 260.0;
        let indent = 24.0;
        let mut t = text(&[("Hello world\nمرحبا بالعالم", plain(14.0))]);
        t.align = TextAlign::Auto;
        let mut options = nsh_core::TextOptions::default();
        options.indent = Some(px(indent));
        let p = engine.prepare_with(&t, &nsh_core::AttachmentAlignments::default(), &options);
        assert!(p.bidi.is_some());
        let m = engine.measure(&p, Some(px(box_w)));
        let lines = engine.lines(&engine.layout(&p, Size::new(px(box_w), m.height)));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].x.0 >= indent - 1.0, "{:?}", lines[0]);
        assert!(lines[0].x.0 < indent + 8.0, "{:?}", lines[0]);
        assert!(
            lines[1].x.0 + lines[1].width.0 <= box_w - indent + 1.0,
            "{:?}",
            lines[1]
        );
        assert!(lines[1].x.0 > 100.0, "{:?}", lines[1]);
    }

    #[test]
    fn per_paragraph_bidi_max_lines_and_attachments() {
        let engine = engine();

        // Truncation inside chunk 0.
        let mut inside0 = text(&[(
            "Hello world wraps across lines here\nمرحبا بالعالم",
            plain(14.0),
        )]);
        inside0.max_lines = 1;
        inside0.ellipsize = EllipsizeMode::Tail;
        let p = engine.prepare(&inside0);
        let m = engine.measure(&p, Some(px(100.0)));
        let laid = engine.layout(&p, Size::new(px(100.0), m.height));
        let l = laid.downcast::<WinLayout>().expect("laid");
        assert_eq!(l.lines.len(), 1);
        assert!(l.runs.iter().any(|r| r.sign));

        // Boundary truncation (`real_lines == remaining && !is_last`) plus attachments.
        let style = plain(14.0);
        let single_with_att = |prefix: &str| {
            let mut single = AttributedText::default();
            let mut single_align = nsh_core::AttachmentAlignments::default();
            single.push(prefix, style);
            single_align.push(
                &mut single,
                nsh_core::geometry::size(Points(12.0), Points(12.0)),
                nsh_core::VerticalAlign::Baseline,
                style,
            );
            engine
                .measure_exact(&engine.prepare_aligned(&single, &single_align), None)
                .width
                .0
        };
        let hello_w = single_with_att("Hi ");
        let arabic_w = single_with_att("م ");
        let mut at_boundary = AttributedText::default();
        let mut alignments = nsh_core::AttachmentAlignments::default();
        at_boundary.push("Hi ", style);
        alignments.push(
            &mut at_boundary,
            nsh_core::geometry::size(Points(12.0), Points(12.0)),
            nsh_core::VerticalAlign::Baseline,
            style,
        );
        at_boundary.push("\nم ", style);
        alignments.push(
            &mut at_boundary,
            nsh_core::geometry::size(Points(12.0), Points(12.0)),
            nsh_core::VerticalAlign::Baseline,
            style,
        );
        at_boundary.push("\nW ", style);
        alignments.push(
            &mut at_boundary,
            nsh_core::geometry::size(Points(12.0), Points(12.0)),
            nsh_core::VerticalAlign::Baseline,
            style,
        );
        at_boundary.ellipsize = EllipsizeMode::Tail;
        at_boundary.align = TextAlign::Auto;

        // Uncapped: all 3 attachments placed on their respective lines.
        let p0 = engine.prepare_aligned(&at_boundary, &alignments);
        assert!(p0.bidi.is_some());
        let m0 = engine.measure(&p0, Some(px(260.0)));
        let l0 = engine.layout(&p0, Size::new(px(260.0), m0.height));
        let a0 = engine.attachments(&l0);
        assert_eq!(a0.len(), 3);
        let y0 = a0[0].expect("att 0").y;
        let y1 = a0[1].expect("att 1").y;
        let y2 = a0[2].expect("att 2").y;
        assert!(y0 < y1 && y1 < y2, "{a0:?}");

        // Capped at chunk 0 boundary: paragraph_cut ellipsis and trailing attachments None.
        let mut c1 = at_boundary.clone();
        c1.max_lines = 1;
        let p1 = engine.prepare_aligned(&c1, &alignments);
        let m1 = engine.measure(&p1, Some(px(260.0)));
        let l1 = engine.layout(&p1, Size::new(px(260.0), m1.height));
        let lines1 = engine.lines(&l1);
        assert_eq!(lines1.len(), 1);
        assert!(
            lines1[0].width.0 > hello_w + 1.0,
            "expected paragraph_cut ellipsis: {:?} vs {hello_w}",
            lines1[0]
        );
        let a1 = engine.attachments(&l1);
        assert_eq!(a1.len(), 3);
        assert!(
            a1[0].is_some() && a1[1].is_none() && a1[2].is_none(),
            "{a1:?}"
        );

        // Capped at chunk 1 boundary: line 1 keeps RTL alignment and gets ellipsis.
        let mut c2 = at_boundary.clone();
        c2.max_lines = 2;
        let p2 = engine.prepare_aligned(&c2, &alignments);
        let m2 = engine.measure(&p2, Some(px(260.0)));
        let l2 = engine.layout(&p2, Size::new(px(260.0), m2.height));
        let lines2 = engine.lines(&l2);
        assert_eq!(lines2.len(), 2);
        assert!(lines2[0].x.0 < 2.0);
        assert!((lines2[1].x.0 + lines2[1].width.0 - 260.0).abs() < 2.0);
        assert!(
            lines2[1].width.0 > arabic_w + 1.0,
            "expected paragraph_cut ellipsis on line 1: {:?} vs {arabic_w}",
            lines2[1]
        );
        let a2 = engine.attachments(&l2);
        assert_eq!(a2.len(), 3);
        assert!(
            a2[0].is_some() && a2[1].is_some() && a2[2].is_none(),
            "{a2:?}"
        );

        // Truncation inside chunk 1.
        let mut inside1 = text(&[(
            "Hello\nمرحبا بالعالم الطويل جدا جدا جدا جدا جدا جدا",
            plain(14.0),
        )]);
        inside1.max_lines = 2;
        inside1.ellipsize = EllipsizeMode::Tail;
        let p = engine.prepare(&inside1);
        let m = engine.measure(&p, Some(px(120.0)));
        let laid = engine.layout(&p, Size::new(px(120.0), m.height));
        let l = laid.downcast::<WinLayout>().expect("laid");
        assert_eq!(l.lines.len(), 2);
        assert!(l.lines[0].info.x.0 < 2.0);
        assert!((l.lines[1].info.x.0 + l.lines[1].info.width.0 - 120.0).abs() < 2.0);
        assert!(l.runs[l.lines[1].runs.clone()].iter().any(|r| r.sign));
    }

    #[test]
    fn per_paragraph_bidi_measure_first_baseline_and_geometry() {
        let engine = engine();
        let line0 = "Hello world";
        let line1 = "مرحبا بالعالم";
        let combined = format!("{line0}\n{line1}");
        let split = (line0.encode_utf16().count() + 1) as u32;
        let total_len = combined.encode_utf16().count() as u32;

        let mut t = text(&[(&combined, plain(14.0))]);
        t.align = TextAlign::Auto;
        let p = engine.prepare(&t);
        assert!(p.bidi.is_some());

        // Unbounded measure must stay finite and match the wider paragraph.
        let natural = engine.measure(&p, None);
        let w0 = engine
            .measure_exact(&engine.prepare(&text(&[(line0, plain(14.0))])), None)
            .width
            .0;
        let w1 = engine
            .measure_exact(&engine.prepare(&text(&[(line1, plain(14.0))])), None)
            .width
            .0;
        let expected_w = w0.max(w1).ceil();
        assert!(
            natural.width.0 > 0.0 && natural.width.0 < 1000.0,
            "{natural:?}"
        );
        assert!(
            (natural.width.0 - expected_w).abs() <= 1.0,
            "{natural:?} vs {expected_w}"
        );

        // first_baseline agrees with line 0.
        let box_w = 260.0;
        let baseline = engine
            .first_baseline(&p, px(box_w))
            .expect("first baseline");
        let m = engine.measure(&p, Some(px(box_w)));
        let laid = engine.layout(&p, Size::new(px(box_w), m.height));
        let lines = engine.lines(&laid);
        assert_eq!(lines.len(), 2);
        assert!((baseline.0 - (lines[0].y + lines[0].ascender).0).abs() < 0.01);

        // caret_rect, hit_test, and range_rects span both chunks cleanly.
        let c0 = engine
            .caret_rect(&laid, TextPosition::new(0, Affinity::Downstream))
            .expect("caret 0");
        let c1 = engine
            .caret_rect(&laid, TextPosition::new(split, Affinity::Downstream))
            .expect("caret split");
        assert!(c0.origin.x.0 < 2.0, "{c0:?}");
        assert!(c1.origin.x.0 > 100.0, "{c1:?}");

        let hit0 = engine.hit_test(
            &laid,
            nsh_core::geometry::point(Points(0.5), Points(lines[0].y.0 + 1.0)),
        );
        let hit1 = engine.hit_test(
            &laid,
            nsh_core::geometry::point(
                Points(lines[1].x.0 + lines[1].width.0 / 2.0),
                Points(lines[1].y.0 + 1.0),
            ),
        );
        assert_eq!(hit0.offset, 0);
        assert!(hit1.offset >= split && hit1.offset <= total_len, "{hit1:?}");

        let mut rects = Vec::new();
        engine.range_rects(&laid, 0..total_len, &mut rects);
        assert!(rects.len() >= 2, "{rects:?}");
        assert!(
            rects
                .iter()
                .any(|r| (r.origin.y.0 - lines[0].y.0).abs() < 0.5)
        );
        assert!(
            rects
                .iter()
                .any(|r| (r.origin.y.0 - lines[1].y.0).abs() < 0.5)
        );
    }

    /// [`offset_map`] answers what [`from_cut`] does, margins and cuts alike.
    #[test]
    fn offset_maps_match_cut_offsets() {
        let pieces = [(0, 2, 0), (4, 6, 3)];
        assert_eq!(offset_map(&pieces, 5), [0, 1, 2, 4, 5, 6]);
        let head = [(4, 6, 1)];
        assert_eq!(offset_map(&head, 3), [0, 4, 5, 6]);
        // "ab\u{FFFC}cde": the margin stands for the paragraph's start.
        let margin = [(0, 2, 0), (2, 5, 3)];
        assert_eq!(offset_map(&margin, 6), [0, 1, 2, 2, 3, 4, 5]);
    }

    #[test]
    fn cut_offsets() {
        // "ab…ef" from "abcdef": the ellipsis stands for "c".
        let pieces = [(0, 2, 0), (4, 6, 3)];
        assert_eq!(from_cut(&pieces, 0), 0);
        assert_eq!(from_cut(&pieces, 1), 1);
        assert_eq!(from_cut(&pieces, 2), 2);
        assert_eq!(from_cut(&pieces, 3), 4);
        assert_eq!(from_cut(&pieces, 4), 5);
        assert_eq!(to_cut(&pieces, 5), Some(4));
        assert_eq!(to_cut(&pieces, 3), None);
        // "…ef": the ellipsis stands for the start.
        assert_eq!(from_cut(&[(4, 6, 1)], 0), 0);
        assert_eq!(from_cut(&[(4, 6, 1)], 1), 4);
    }

    /// What is measured at a width lays out in as many lines at the
    /// measured size (the core sizes text views from `measure`).
    #[test]
    fn layout_matches_measure() {
        let engine = engine();
        let plain = plain(15.0);
        let texts = [
            text(&[(
                "The quick brown fox jumps over the lazy dog, again and again.",
                plain,
            )]),
            text(&[
                (
                    "Spaced letters ",
                    ResolvedTextStyle {
                        letter_spacing: px(1.3),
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
                        font_size: px(31.0),
                        line_height: px(40.0),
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
                let size = engine.measure(&prepared, Some(px(width as f32)));
                let measured_lines = engine.configure(&prepared, Some(width as f32));
                let lines = engine.lines(&engine.layout(&prepared, size));
                assert_eq!(lines.len(), measured_lines, "{:?} at {width}", t.text);
                let bottom = lines.last().map_or(0.0, |l| (l.y + l.height).0);
                assert!(
                    bottom <= size.height.0,
                    "{:?} at {width}: {bottom} > {size:?}",
                    t.text
                );
                for line in &lines {
                    assert!(
                        line.x.0 >= -0.01 && line.x + line.width <= size.width + px(2.0),
                        "{:?} at {width}: {line:?} in {size:?}",
                        t.text
                    );
                }
            }
        }
    }

    #[test]
    fn wrapping_widths() {
        let engine = engine();
        let t = text(&[("The quick brown fox jumps over the lazy dog", plain(15.0))]);
        let prepared = engine.prepare(&t);
        let one = engine.measure(&prepared, None);
        let wrapped = engine.measure(&prepared, Some(one.width / 2.0));
        assert!(wrapped.width <= (one.width / 2.0).ceil(), "{wrapped:?}");
        assert!(wrapped.height >= one.height * 2.0, "{wrapped:?} vs {one:?}");
        // No wrapping: as wide as the text, past the width.
        let mut t = t.clone();
        t.no_wrap = true;
        let prepared = engine.prepare(&t);
        assert_eq!(engine.measure(&prepared, Some(px(50.0))), one);
    }

    #[test]
    fn line_heights() {
        let engine = engine();
        let t = text(&[(
            "Line height on every line of a paragraph that wraps a few times",
            ResolvedTextStyle {
                font_size: px(16.0),
                line_height: px(30.0),
                ..Default::default()
            },
        )]);
        let (size, layout) = layout_of(&engine, &t, Some(150.0));
        let lines = engine.lines(&layout);
        assert!(lines.len() > 2);
        for (i, l) in lines.iter().enumerate() {
            assert!((l.height.0 - 30.0).abs() < 0.01, "{l:?}");
            assert!((l.y.0 - 30.0 * i as f32).abs() < 0.01, "{l:?}");
        }
        assert!(
            (size.height.0 - 30.0 * lines.len() as f32).abs() < 0.01,
            "{size:?}"
        );
        // A bigger span only grows its own line.
        let small = plain(14.0);
        let t = text(&[
            ("Small ", small),
            ("Big", plain(32.0)),
            (" and then enough small text to wrap onto more lines", small),
        ]);
        let (_, layout) = layout_of(&engine, &t, Some(180.0));
        let lines = engine.lines(&layout);
        assert!(lines.len() > 2);
        assert!(lines[0].height > lines[1].height * 1.5, "{lines:?}");
        assert!(
            (lines[1].height - lines[2].height).0.abs() < 0.01,
            "{lines:?}"
        );
    }

    #[test]
    fn tight_line_height_reports_glyph_vertical_overflow() {
        let engine = engine();
        let overflow = |t: &AttributedText, width: Option<f32>, frame_height: Option<f32>| {
            let (size, layout) = layout_of(&engine, t, width);
            let win = layout.downcast::<WinLayout>().expect("WinLayout");
            layout_vertical_overflow(win, 0.0, frame_height.unwrap_or(size.height.0))
        };

        // M3 displayLarge (57 / 64) on Segoe UI (~1.33em natural height) has
        // negative half-leading, so both ascenders and descenders reach outside
        // the 64pt line box.
        let tight = text(&[(
            "Aa Large",
            ResolvedTextStyle {
                font_size: px(57.0),
                line_height: px(64.0),
                ..Default::default()
            },
        )]);
        let (above, below) = overflow(&tight, None, None);
        assert!(
            above > 0.0 && below > 0.0,
            "expected overhang: ({above}, {below})"
        );

        // Loose line height needs no extra clip room.
        let loose = text(&[(
            "Aa Large",
            ResolvedTextStyle {
                font_size: px(16.0),
                line_height: px(30.0),
                ..Default::default()
            },
        )]);
        assert_eq!(overflow(&loose, None, None), (0.0, 0.0));

        // Extra lines below a fixed-height frame stay clipped.
        let multi = text(&[(
            "First line\nSecond line\nThird line",
            ResolvedTextStyle {
                font_size: px(16.0),
                line_height: px(30.0),
                ..Default::default()
            },
        )]);
        assert_eq!(overflow(&multi, Some(200.0), Some(30.0)), (0.0, 0.0));
    }

    #[test]
    fn letter_spacing_widens() {
        let engine = engine();
        let t = text(&[("Spacing", plain(15.0))]);
        let spaced = text(&[(
            "Spacing",
            ResolvedTextStyle {
                letter_spacing: px(4.0),
                ..plain(15.0)
            },
        )]);
        let a = engine.measure(&engine.prepare(&t), None);
        let b = engine.measure(&engine.prepare(&spaced), None);
        // Seven letters, four points after each.
        assert!(
            (b.width - a.width - px(28.0)).abs() <= px(1.0),
            "{a:?} {b:?}"
        );
        assert_eq!(a.height, b.height);
    }

    #[test]
    fn font_variants_apply() {
        let engine = engine();
        let digits = |variant: u8, features: &str| {
            let style = ResolvedTextStyle {
                font_variant: nsh_core::FontVariant(variant),
                font_feature_settings: nsh_core::FontFeatureSettings::parse(features).unwrap(),
                // Not the UI font: that is another one in some languages.
                font_family: Some(nsh_core::FontFamily::new("Segoe UI")),
                ..plain(20.0)
            };
            engine
                .measure(&engine.prepare(&text(&[("1111 abc", style)])), None)
                .width
        };
        // Segoe UI's digits are tabular; proportional ones make "1" narrow.
        let variant = nsh_core::FontVariant::PROPORTIONAL_NUMS;
        let proportional = digits(variant, "normal");
        let normal = digits(0, "normal");
        assert!(proportional < normal - px(5.0), "{proportional} {normal}");
        assert_eq!(digits(0, "'pnum' 1"), proportional);
        assert_eq!(digits(variant, "'pnum' 0"), normal);
        assert_eq!(digits(variant, "normal"), proportional);
    }

    fn test_font_bytes(rel: &str) -> Option<Vec<u8>> {
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).ok()
    }

    #[test]
    fn font_variations_apply() {
        let (Some(bare_variable), Some(variable)) = (
            test_font_bytes("../nsh-platform-web/tests/fonts/AdwaitaSans-Var-Subset.ttf"),
            test_font_bytes("tests/fonts/InterVariable-Stat-Subset.ttf"),
        ) else {
            return;
        };
        for (family, data) in [
            ("Adwaita Sans", bare_variable.as_slice()),
            ("NSH Test Variable", variable.as_slice()),
        ] {
            add_font(data).unwrap();
            let engine = engine();
            let width = |axes: &str, weight| {
                let style = ResolvedTextStyle {
                    font_family: Some(nsh_core::FontFamily::new(family)),
                    font_weight: weight,
                    font_variation_settings: nsh_core::FontVariationSettings::parse(axes).unwrap(),
                    ..plain(40.0)
                };
                engine
                    .measure(&engine.prepare(&text(&[("HHHHHHHH", style)])), None)
                    .width
            };
            let normal = width("normal", 400);
            // Both ends of the axis: the platform may pick one by the font size.
            let small = width("'opsz' 14", 400);
            let display = width("'opsz' 32", 400);
            assert!((display - small).abs() > px(1.0), "{display} {small}");
            // The weight stays, and a `wght` axis wins over it, as in CSS.
            let bold = width("normal", 900);
            assert!((bold - normal).abs() > px(1.0), "{bold} {normal}");
            assert_eq!(width("'opsz' 14", 900), bold);
            assert!((width("'opsz' 32", 900) - display).abs() > px(1.0));
            let wght = width("'wght' 900", 400);
            assert!((wght - bold).abs() < px(0.5), "{wght} {bold}");
            // An axis the font lacks does nothing.
            assert!((width("'GRAD' 150", 400) - normal).abs() < px(0.5));
            assert_eq!(width("normal", 400), normal);
        }
    }

    #[test]
    fn registered_variable_fonts_take_the_weights_of_the_file() {
        use skrifa::{MetadataProvider as _, instance::Size};
        let (Some(bare_variable), Some(variable)) = (
            test_font_bytes("../nsh-platform-web/tests/fonts/AdwaitaSans-Var-Subset.ttf"),
            test_font_bytes("tests/fonts/InterVariable-Stat-Subset.ttf"),
        ) else {
            return;
        };
        // Without a `STAT` table, and with one.
        for (family, data) in [
            ("Adwaita Sans", bare_variable.as_slice()),
            ("NSH Test Variable", variable.as_slice()),
        ] {
            add_font(data).unwrap();
            let engine = engine();
            let file = parse_font(data).unwrap();
            let glyph = file.charmap().map('H').unwrap();
            for weight in (100..=900).step_by(100) {
                let style = ResolvedTextStyle {
                    font_family: Some(nsh_core::FontFamily::new(family)),
                    font_weight: weight,
                    ..plain(40.0)
                };
                let prepared = engine.prepare(&text(&[("HHHHHHHH", style)]));
                let size = engine.measure(&prepared, None);
                let at = file.axes().location([("wght", f32::from(weight))]);
                let advance = file
                    .glyph_metrics(Size::new(40.0), &at)
                    .advance_width(glyph);
                let expected = advance.unwrap() * 8.0;
                assert!(
                    (size.width.0 - expected).abs() <= 1.0,
                    "{family} {weight}: {size:?}, {expected} in the file"
                );
                let layout = engine.layout(&prepared, size);
                let layout = layout.downcast::<WinLayout>().unwrap();
                // SAFETY: a COM call on a live font face.
                let simulated = unsafe { layout.runs[0].font.face.0.GetSimulations() };
                assert_eq!(simulated.0, 0, "{family} {weight}");
            }
        }
    }

    #[test]
    fn registered_fonts_are_found_by_the_family_in_the_file() {
        let (Some(variable), Some(black)) = (
            test_font_bytes("tests/fonts/InterVariable-Stat-Subset.ttf"),
            test_font_bytes("tests/fonts/Inter-Black-Subset.ttf"),
        ) else {
            return;
        };
        add_font(&variable).unwrap();
        add_font(&black).unwrap();
        for family in ["NSH Test Variable", "NSH Test Black", "nsh test black"] {
            for weight in [300, 400, 700] {
                let found = resolve_family(Some(family), weight, false);
                assert!(found.collection.is_some(), "{family} {weight}");
                // Inputs draw it too.
                assert!(found.gdi_custom, "{family} {weight}");
            }
        }
        assert_eq!(
            resolve_family(Some("NSH Test Black"), 400, false).gdi_name,
            "NSH Test Black"
        );
        // What DirectWrite calls them.
        for family in ["NSH Test Variable Text", "NSH Test"] {
            let found = resolve_family(Some(family), 400, false);
            assert!(found.collection.is_some(), "{family}");
        }
    }

    /// DirectWrite has the display face in a family of its own, "NSH Test Serif
    /// Display": the family in the file has it too, after its regular face.
    #[test]
    fn a_display_face_does_not_replace_the_regular_one() {
        let engine = engine();
        let width = |family| {
            let style = ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new(family)),
                ..plain(40.0)
            };
            engine
                .measure(&engine.prepare(&text(&[("HHHHHHHH", style)])), None)
                .width
        };
        let (Some(regular_font), Some(display_font)) = (
            test_font_bytes("tests/fonts/Inter-Regular-Subset.ttf"),
            test_font_bytes("tests/fonts/Inter-Display-Subset.ttf"),
        ) else {
            return;
        };
        add_font(&regular_font).unwrap();
        let regular = width("NSH Test Serif");
        add_font(&display_font).unwrap();
        assert_eq!(width("NSH Test Serif"), regular);
        assert!(width("NSH Test Serif Display") < regular - px(5.0));
    }

    /// Inputs take the names GDI has for registered fonts.
    #[test]
    fn fallback_faces_of_registered_fonts_have_their_gdi_names() {
        let (Some(variable), Some(black)) = (
            test_font_bytes("tests/fonts/InterVariable-Stat-Subset.ttf"),
            test_font_bytes("tests/fonts/Inter-Black-Subset.ttf"),
        ) else {
            return;
        };
        add_font(&variable).unwrap();
        add_font(&black).unwrap();
        let family = resolve_family(Some("'NSH Test Black', 'NSH Test Variable'"), 400, false);
        let text: Vec<u16> = "HΔ".encode_utf16().collect();
        assert_eq!(
            fallback_faces(&text, &family, 400, false, ""),
            [(1, 1, "NSH Test Variable Text".to_owned())]
        );
    }

    struct TempFontDir(std::path::PathBuf);

    impl TempFontDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("nsh-font-test-{}-{tag}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str, bytes: &[u8]) -> std::path::PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempFontDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Clones a TrueType fixture and replaces `old_family` (plus its
    /// space-stripped PostScript name) with `new_family` of the same length,
    /// updating table and `head` checksums so the font stays spec-compliant.
    fn rename_ttf(base: &[u8], old_family: &str, new_family: &str) -> Vec<u8> {
        let mut data = base.to_vec();
        let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
        let checksum = |slice: &[u8]| -> u32 {
            let mut sum = 0u32;
            for chunk in slice.chunks(4) {
                let mut word = [0u8; 4];
                word[..chunk.len()].copy_from_slice(chunk);
                sum = sum.wrapping_add(u32::from_be_bytes(word));
            }
            sum
        };
        let encode_utf16be =
            |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_be_bytes).collect() };
        let replace_utf16be = |table: &mut [u8], from: &str, to: &str| -> usize {
            let from = encode_utf16be(from);
            let to = encode_utf16be(to);
            assert_eq!(from.len(), to.len(), "replacement must keep byte length");
            let mut replaced = 0;
            let mut i = 0;
            while i + from.len() <= table.len() {
                if table[i..].starts_with(&from) {
                    table[i..i + from.len()].copy_from_slice(&to);
                    replaced += 1;
                    i += from.len();
                } else {
                    i += 1;
                }
            }
            replaced
        };

        let mut head_offset = None;
        let mut name_record = None;
        for idx in 0..num_tables {
            let rec = 12 + idx * 16;
            let tag = &data[rec..rec + 4];
            let offset = u32::from_be_bytes(data[rec + 8..rec + 12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(data[rec + 12..rec + 16].try_into().unwrap()) as usize;
            if tag == b"head" {
                head_offset = Some(offset);
            } else if tag == b"name" {
                name_record = Some((rec, offset, len));
            }
        }
        let (rec, name_off, name_len) = name_record.expect("fixture has name table");
        let head_off = head_offset.expect("fixture has head table");

        let count = replace_utf16be(
            &mut data[name_off..name_off + name_len],
            old_family,
            new_family,
        );
        assert!(count > 0, "expected {old_family:?} in fixture name table");
        let old_ps = old_family.replace(' ', "");
        let new_ps = new_family.replace(' ', "");
        if old_ps != old_family {
            let ps_count =
                replace_utf16be(&mut data[name_off..name_off + name_len], &old_ps, &new_ps);
            assert!(ps_count > 0, "expected {old_ps:?} in fixture name table");
        }

        let name_sum = checksum(&data[name_off..name_off + name_len]);
        data[rec + 4..rec + 8].copy_from_slice(&name_sum.to_be_bytes());
        data[head_off + 8..head_off + 12].copy_from_slice(&0u32.to_be_bytes());
        let adj = 0xB1B0_AFBAu32.wrapping_sub(checksum(&data));
        data[head_off + 8..head_off + 12].copy_from_slice(&adj.to_be_bytes());
        data
    }

    fn registry_key_count(key: u64) -> usize {
        let registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        registry.0.files.iter().filter(|&&k| k == key).count()
    }

    #[test]
    fn file_backed_variable_font_matches_weights_families_and_gdi() {
        use skrifa::{MetadataProvider as _, instance::Size};

        let (Some(variable), Some(black)) = (
            test_font_bytes("tests/fonts/InterVariable-Stat-Subset.ttf"),
            test_font_bytes("tests/fonts/Inter-Black-Subset.ttf"),
        ) else {
            return;
        };
        let var_bytes = rename_ttf(&variable, "NSH Test Variable", "NSH File Variable");
        let black_bytes = rename_ttf(&black, "NSH Test Black", "NSH File Black");
        let dir = TempFontDir::new("var-file");
        let var_path = dir.write("variable.ttf", &var_bytes);
        let black_path = dir.write("black.ttf", &black_bytes);

        let engine = engine();
        assert_eq!(
            engine.register_font_file(&mut || Some(var_path.clone())),
            Ok(true)
        );
        assert_eq!(
            engine.register_font_file(&mut || Some(black_path.clone())),
            Ok(true)
        );

        let file = parse_font(&var_bytes).unwrap();
        let glyph = file.charmap().map('H').unwrap();
        for weight in (100..=900).step_by(100) {
            let style = ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new("NSH File Variable")),
                font_weight: weight,
                ..plain(40.0)
            };
            let prepared = engine.prepare(&text(&[("HHHHHHHH", style)]));
            let size = engine.measure(&prepared, None);
            let at = file.axes().location([("wght", f32::from(weight))]);
            let advance = file
                .glyph_metrics(Size::new(40.0), &at)
                .advance_width(glyph);
            let expected = advance.unwrap() * 8.0;
            assert!(
                (size.width.0 - expected).abs() <= 1.0,
                "NSH File Variable {weight}: {size:?}, {expected} in the file"
            );
            let layout = engine.layout(&prepared, size);
            let layout = layout.downcast::<WinLayout>().unwrap();
            // SAFETY: a COM call on a live font face.
            let simulated = unsafe { layout.runs[0].font.face.0.GetSimulations() };
            assert_eq!(simulated.0, 0, "NSH File Variable {weight}");
        }

        for family in ["NSH File Variable", "NSH File Black", "nsh file black"] {
            for weight in [300, 400, 700] {
                let found = resolve_family(Some(family), weight, false);
                assert!(found.collection.is_some(), "{family} {weight}");
                assert!(found.gdi_custom, "{family} {weight}");
                assert!(has_gdi_family(family), "{family} {weight}");
            }
        }
        assert_eq!(
            resolve_family(Some("NSH File Black"), 400, false).gdi_name,
            "NSH File Black"
        );
        for family in ["NSH File Variable Text", "NSH File"] {
            let found = resolve_family(Some(family), 400, false);
            assert!(found.collection.is_some(), "{family}");
        }

        let family = resolve_family(Some("'NSH File Black', 'NSH File Variable'"), 400, false);
        let units: Vec<u16> = "HΔ".encode_utf16().collect();
        assert_eq!(
            fallback_faces(&units, &family, 400, false, ""),
            [(1, 1, "NSH File Variable Text".to_owned())]
        );
    }

    #[test]
    fn file_then_memory_registration_deduplicates() {
        let Some(regular) = test_font_bytes("tests/fonts/Inter-Regular-Subset.ttf") else {
            return;
        };
        let bytes = rename_ttf(&regular, "NSH Test Serif", "NSH Dedup F2M1");
        let key = hash(&bytes);
        let dir = TempFontDir::new("dedup-f2m");
        let path = dir.write("font.ttf", &bytes);

        assert_eq!(registry_key_count(key), 0);

        assert_eq!(add_font_file(&path), Ok(true));
        assert_eq!(registry_key_count(key), 1);

        add_font(&bytes).unwrap();
        assert_eq!(registry_key_count(key), 1);
    }

    #[test]
    fn memory_then_file_registration_deduplicates() {
        let Some(regular) = test_font_bytes("tests/fonts/Inter-Regular-Subset.ttf") else {
            return;
        };
        let bytes = rename_ttf(&regular, "NSH Test Serif", "NSH Dedup M2F1");
        let key = hash(&bytes);
        let dir = TempFontDir::new("dedup-m2f");
        let path = dir.write("font.ttf", &bytes);

        assert_eq!(registry_key_count(key), 0);

        add_font(&bytes).unwrap();
        assert_eq!(registry_key_count(key), 1);

        assert_eq!(add_font_file(&path), Ok(true));
        assert_eq!(registry_key_count(key), 1);
    }

    #[test]
    fn add_font_file_defers_woff_and_rejects_missing_or_invalid() {
        let dir = TempFontDir::new("woff-invalid");
        let woff = dir.write("font.woff", b"wOFF\x00\x01\x00\x00payload");
        let woff2 = dir.write("font.woff2", b"wOF2\x00\x01\x00\x00payload");
        let short = dir.write("short.ttf", b"ab");
        let invalid = dir.write("invalid.ttf", b"not a valid font file");
        let missing = dir.0.join("missing.ttf");

        assert_eq!(add_font_file(&woff), Ok(false));
        assert_eq!(add_font_file(&woff2), Ok(false));
        assert_eq!(add_font_file(&short), Ok(false));
        assert!(add_font_file(&missing).is_err());
        assert!(add_font_file(&invalid).is_err());
    }

    #[test]
    fn win32_font_path_strips_short_verbatim_drive_only() {
        assert_eq!(
            win32_font_path(Path::new(r"\\?\C:\fonts\demo.ttf"))
                .unwrap()
                .to_string_lossy(),
            r"C:\fonts\demo.ttf"
        );
        let unc = r"\\?\UNC\server\share\demo.ttf";
        assert_eq!(
            win32_font_path(Path::new(unc)).unwrap().to_string_lossy(),
            unc
        );
        let boundary_short = format!(r"C:\{}.ttf", "a".repeat(252));
        assert_eq!(boundary_short.len(), 259);
        assert_eq!(
            win32_font_path(Path::new(&format!(r"\\?\{boundary_short}")))
                .unwrap()
                .to_string_lossy(),
            boundary_short
        );
        let boundary_long = format!(r"\\?\C:\{}.ttf", "a".repeat(253));
        assert_eq!(boundary_long.len() - 4, 260);
        assert_eq!(
            win32_font_path(Path::new(&boundary_long))
                .unwrap()
                .to_string_lossy(),
            boundary_long
        );
    }

    #[test]
    fn file_backed_font_accepts_canonicalized_verbatim_path() {
        let Some(regular) = test_font_bytes("tests/fonts/Inter-Regular-Subset.ttf") else {
            return;
        };
        let bytes = rename_ttf(&regular, "NSH Test Serif", "NSH Verbatim 1");
        let dir = TempFontDir::new("verbatim");
        let path = dir.write("verbatim.ttf", &bytes);
        let canonical = std::fs::canonicalize(&path).unwrap();
        assert!(
            canonical.to_string_lossy().starts_with(r"\\?\"),
            "expected verbatim path from canonicalize: {canonical:?}"
        );
        if canonical.as_os_str().len() - 4 < 260 {
            assert!(
                !win32_font_path(&canonical)
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(r"\\?\")
            );
        }

        assert_eq!(add_font_file(&canonical), Ok(true));
        let found = resolve_family(Some("NSH Verbatim 1"), 400, false);
        assert!(found.collection.is_some());
        assert!(found.gdi_custom);
        assert!(has_gdi_family("NSH Verbatim 1"));
    }

    #[test]
    fn file_backed_font_allows_rename_and_temp_dir_removal_while_active() {
        use skrifa::{
            MetadataProvider as _,
            instance::{LocationRef, Size},
        };

        let Some(regular) = test_font_bytes("tests/fonts/Inter-Regular-Subset.ttf") else {
            return;
        };
        let bytes = rename_ttf(&regular, "NSH Test Serif", "NSH LiveMove 1");
        let dir = TempFontDir::new("live-move");
        let font_path = dir.write("live.ttf", &bytes);
        let engine = engine();
        assert_eq!(
            engine.register_font_file(&mut || Some(font_path.clone())),
            Ok(true)
        );

        let file = parse_font(&bytes).unwrap();
        let glyph = file.charmap().map('H').unwrap();
        let expected_h = file
            .glyph_metrics(Size::new(40.0), LocationRef::default())
            .advance_width(glyph)
            .unwrap();

        let style = ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new("NSH LiveMove 1")),
            ..plain(40.0)
        };
        let before_prepared = engine.prepare(&text(&[("HHHHHHHH", style)]));
        let before_size = engine.measure(&before_prepared, None);
        assert!(
            (before_size.width.0 - expected_h * 8.0).abs() <= 1.0,
            "{before_size:?}, expected {}",
            expected_h * 8.0
        );
        let active_layout = engine.layout(&before_prepared, before_size);
        let active_win = active_layout.downcast::<WinLayout>().unwrap();
        assert!(!active_win.runs.is_empty());

        let renamed_path = dir.0.join("live-renamed.ttf");
        std::fs::rename(&font_path, &renamed_path).unwrap();
        std::fs::remove_dir_all(&dir.0).unwrap();
        assert!(!dir.0.exists());

        let after_prepared = engine.prepare(&text(&[("HHHH", style)]));
        let after_size = engine.measure(&after_prepared, None);
        assert!(
            (after_size.width.0 - expected_h * 4.0).abs() <= 1.0,
            "{after_size:?}, expected {}",
            expected_h * 4.0
        );
        let after_layout = engine.layout(&after_prepared, after_size);
        let after_win = after_layout.downcast::<WinLayout>().unwrap();
        assert!(!after_win.runs.is_empty());
        drop(active_layout);
    }

    #[test]
    fn gdi_file_failure_falls_back_to_memory_registration() {
        let Some(regular) = test_font_bytes("tests/fonts/Inter-Regular-Subset.ttf") else {
            return;
        };
        let bytes = rename_ttf(&regular, "NSH Test Serif", "NSH Gdi Fallbk");
        let missing = HSTRING::from(r"C:\nsh-nonexistent-gdi-fallback-test.ttf");

        assert!(!has_gdi_family("NSH Gdi Fallbk"));
        let (handles_before, handles_after) = {
            let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
            let r = &mut registry.0;
            let before = r.gdi_handles.len();
            register_gdi_file_or_mem(r, &missing, &bytes);
            (before, r.gdi_handles.len())
        };

        assert_eq!(handles_after, handles_before + 1);
        assert!(has_gdi_family("NSH Gdi Fallbk"));
    }

    #[test]
    fn input_placeholder_applies_explicit_font_features() {
        let engine = engine();
        let width = |features: &str, variant| {
            let style = ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new("Segoe UI")),
                font_variant: nsh_core::FontVariant(variant),
                font_feature_settings: nsh_core::FontFeatureSettings::parse(features).unwrap(),
                ..plain(20.0)
            };
            let t = text(&[("1111 abc", style)]);
            let format = engine.format(&t, false, true).unwrap();
            let units: Vec<u16> = t.text.encode_utf16().collect();
            // SAFETY: COM calls with valid text and live objects.
            let layout = unsafe {
                engine
                    .factory
                    .CreateTextLayout(&units, &format, UNBOUNDED_WIDTH, UNBOUNDED)
            }
            .unwrap();
            apply_placeholder_typography(&layout, &style, units.len() as u32);
            let mut metrics = DWRITE_TEXT_METRICS::default();
            // SAFETY: COM call with a local out value.
            unsafe { layout.GetMetrics(&mut metrics) }.unwrap();
            metrics.widthIncludingTrailingWhitespace
        };
        let variant = nsh_core::FontVariant::PROPORTIONAL_NUMS;
        let normal = width("normal", 0);
        let proportional = width("'pnum' 1", 0);
        assert!(proportional < normal - 5.0, "{proportional} {normal}");
        // Do not change the existing variant-only placeholder rendering.
        assert_eq!(width("normal", variant), normal);
        assert_eq!(width("'pnum' 0", variant), normal);
    }

    #[test]
    fn attachments_sit_by_vertical_align() {
        let engine = engine();
        let style = ResolvedTextStyle::default();
        // The first line's top of a 30 pt attachment after "Ax", and the
        // line's extent above and below its baseline.
        let place = |align| {
            let mut t = text(&[("Ax", style)]);
            let mut alignments = nsh_core::AttachmentAlignments::default();
            alignments.push(
                &mut t,
                nsh_core::geometry::size(Points(10.0), Points(30.0)),
                align,
                style,
            );
            let prepared = engine.prepare_aligned(&t, &alignments);
            let size = engine.measure(&prepared, None);
            let layout = engine.layout(&prepared, size);
            let line = engine.lines(&layout).remove(0);
            let top = engine.attachments(&layout)[0].expect("shown").y.0;
            (top, line.ascender.0, line.descender.0)
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        // Its bottom on the baseline.
        let (top, up, _) = place(nsh_core::VerticalAlign::Baseline);
        assert!(near(top + 30.0, up), "{top} {up}");
        // Its top at the font's: the line grows below the baseline.
        let (top, up, down) = place(nsh_core::VerticalAlign::TextTop);
        assert!(near(top, 0.0) && near(up + down, 30.0), "{top} {up} {down}");
        // Its bottom at the font's: the line grows above the baseline.
        let (top, up, down) = place(nsh_core::VerticalAlign::TextBottom);
        assert!(
            near(top + 30.0, up + down) && near(top, 0.0),
            "{top} {up} {down}"
        );
        // Middle above the baseline.
        let (top, up, _) = place(nsh_core::VerticalAlign::Middle);
        assert!(top + 15.0 < up, "{top} {up}");
    }

    #[test]
    fn baseline_shift_grows_the_line_of_a_shifted_run() {
        let engine = engine();
        let measure = |shift: f32, line_height: f32| {
            let base = ResolvedTextStyle {
                font_size: px(14.0),
                line_height: px(line_height),
                ..Default::default()
            };
            let t = text(&[
                ("x", base),
                (
                    "2",
                    ResolvedTextStyle {
                        font_size: px(10.0),
                        baseline_shift: px(shift),
                        ..base
                    },
                ),
                ("y", base),
            ]);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, None);
            let baseline = engine
                .first_baseline(&prepared, size.width)
                .expect("a first line");
            let layout = engine.layout(&prepared, size);
            let win = layout.downcast::<WinLayout>().expect("WinLayout");
            let baselines: Vec<f32> = win.runs.iter().map(|r| r.baseline).collect();
            (size.height.0, baseline.0, baselines)
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.02;

        let (flat, flat_base, _) = measure(0.0, 0.0);
        // A small superscript keeps the 10 pt run inside the 14 pt line.
        let (small_h, small_base, small_runs) = measure(4.0, 0.0);
        assert!(near(small_h, flat), "{small_h} vs {flat}");
        assert!(near(small_base, flat_base), "{small_base} vs {flat_base}");
        assert_eq!(small_runs.len(), 3, "{small_runs:?}");
        assert!(near(small_runs[0], small_base), "{small_runs:?}");
        assert!(near(small_runs[1], small_base - 4.0), "{small_runs:?}");
        assert!(near(small_runs[2], small_base), "{small_runs:?}");

        // Raised past ascent: line grows above and baseline moves down.
        let (up_h, up_base, up_runs) = measure(12.0, 0.0);
        assert!(up_h >= flat + 7.0, "{up_h} vs {flat}");
        assert!(up_base > flat_base + 7.0, "{up_base} vs {flat_base}");
        assert!(near(up_runs[1], up_base - 12.0), "{up_runs:?}");

        // Lowered past descent: line grows below while baseline stays put.
        let (down_h, down_base, down_runs) = measure(-9.0, 0.0);
        assert!(down_h >= flat + 5.0, "{down_h} vs {flat}");
        assert!(near(down_base, flat_base), "{down_base} vs {flat_base}");
        assert!(near(down_runs[1], down_base + 9.0), "{down_runs:?}");

        // A fixed line height keeps shifts that fit and grows for those
        // that reach past it.
        let (fit_h, _, _) = measure(4.0, 24.0);
        assert!(near(fit_h, 24.0), "{fit_h}");
        let (tall_up_h, _, _) = measure(20.0, 24.0);
        assert!(tall_up_h > 24.0, "{tall_up_h}");
        let (tall_down_h, _, _) = measure(-12.0, 24.0);
        assert!(tall_down_h > 24.0, "{tall_down_h}");
    }

    #[test]
    fn baseline_shift_splits_same_font_runs_ltr_and_rtl() {
        let engine = engine();
        let body = plain(14.0);
        let shifted = |shift: f32| ResolvedTextStyle {
            baseline_shift: px(shift),
            ..body
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.02;

        // Same font, size and weight across all three spans (LTR).
        let ltr = text(&[("x", body), ("2", shifted(6.0)), ("y", body)]);
        let (_, layout) = layout_of(&engine, &ltr, None);
        let win = layout.downcast::<WinLayout>().expect("WinLayout");
        assert_eq!(win.runs.len(), 3, "expected 3 split runs");
        let base = (win.lines[0].info.y + win.lines[0].info.ascender).0;
        assert!(near(win.runs[0].baseline, base));
        assert!(near(win.runs[1].baseline, base - 6.0));
        assert!(near(win.runs[2].baseline, base));
        assert!(near(
            win.runs[1].left(),
            win.runs[0].left() + win.runs[0].width()
        ));
        assert!(near(
            win.runs[2].left(),
            win.runs[1].left() + win.runs[1].width()
        ));

        // Same font, size and weight across all three spans (RTL).
        let rtl = text(&[
            ("\u{05D0}\u{05D1}", body),
            ("\u{05D2}", shifted(-5.0)),
            ("\u{05D3}\u{05D4}", body),
        ]);
        let (_, layout) = layout_of(&engine, &rtl, None);
        let win = layout.downcast::<WinLayout>().expect("WinLayout");
        assert_eq!(win.runs.len(), 3, "expected 3 split RTL runs");
        let base = (win.lines[0].info.y + win.lines[0].info.ascender).0;
        let run_for = |offset: u32| {
            win.runs
                .iter()
                .find(|r| r.indices.contains(&offset))
                .expect("run for offset")
        };
        let (r0, r1, r2) = (run_for(0), run_for(2), run_for(3));
        assert!(near(r0.baseline, base));
        assert!(near(r1.baseline, base + 5.0));
        assert!(near(r2.baseline, base));
        assert!(r1.left() + r1.width() <= r0.left() + 0.02);
        assert!(r2.left() + r2.width() <= r1.left() + 0.02);

        // Same font, size and weight with differing non-zero shifts (LTR).
        let diff_shifts = text(&[("x", shifted(6.0)), ("2", shifted(-5.0))]);
        let (_, layout) = layout_of(&engine, &diff_shifts, None);
        let win = layout.downcast::<WinLayout>().expect("WinLayout");
        assert_eq!(
            win.runs.len(),
            2,
            "expected 2 split runs for differing shifts"
        );
        let base = (win.lines[0].info.y + win.lines[0].info.ascender).0;
        assert!(near(win.runs[0].baseline, base - 6.0));
        assert!(near(win.runs[1].baseline, base + 5.0));

        // Superscript-sized "f" + shifted "i" stays split on installed fonts
        // without calling `SetTypography` for `baseline_shift`.
        for family in ["Calibri", "Georgia"] {
            let fbody = ResolvedTextStyle {
                font_family: Some(nsh_core::FontFamily::new(family)),
                ..plain(16.0)
            };
            let fsup = ResolvedTextStyle {
                font_size: px(11.0),
                baseline_shift: px(6.0),
                ..fbody
            };
            let lig = text(&[("f", fbody), ("i", fsup)]);
            let (_, layout) = layout_of(&engine, &lig, None);
            let win = layout.downcast::<WinLayout>().expect("WinLayout");
            let base = (win.lines[0].info.y + win.lines[0].info.ascender).0;
            assert!(
                win.runs.len() == 2
                    && win.runs[0].indices.contains(&0)
                    && win.runs[1].indices.contains(&1),
                "{family}: expected f and superscript i in separate runs, got {} runs with indices {:?}",
                win.runs.len(),
                win.runs.iter().map(|r| &r.indices).collect::<Vec<_>>()
            );
            assert!(near(win.runs[0].baseline, base));
            assert!(near(win.runs[1].baseline, base - 6.0));
            // Same non-zero shift stays together in one run.
            let lig_same = text(&[("fi", fsup)]);
            let (_, layout) = layout_of(&engine, &lig_same, None);
            let win = layout.downcast::<WinLayout>().expect("WinLayout");
            assert_eq!(
                win.runs.len(),
                1,
                "{family}: expected fi within one shifted span to stay in one run, got {}",
                win.runs.len()
            );
        }

        // Keeping `baseline_shift` off `SetTypography` preserves identical
        // `Segoe UI` kerning on `"Water is "` whether laid out alone or after
        // a paragraph containing a shifted span.
        let segoe = DWriteTextEngine::new("Segoe UI".into());
        let segoe_body = ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new("Segoe UI")),
            ..plain(15.0)
        };
        let segoe_sub = ResolvedTextStyle {
            baseline_shift: px(-3.0),
            ..segoe_body
        };
        let alone = text(&[("Water is ", segoe_body)]);
        let after_shift = text(&[
            ("H", segoe_body),
            ("2", segoe_sub),
            ("O\n", segoe_body),
            ("Water is ", segoe_body),
        ]);
        let (_, alone_layout) = layout_of(&segoe, &alone, None);
        let (_, after_layout) = layout_of(&segoe, &after_shift, None);
        let alone_win = alone_layout.downcast::<WinLayout>().expect("WinLayout");
        let after_win = after_layout.downcast::<WinLayout>().expect("WinLayout");
        let tail_line = &after_win.lines[1];
        assert_eq!(
            alone_win.runs[0].advances,
            after_win.runs[tail_line.runs.start].advances
        );
    }

    #[test]
    fn baseline_shift_moves_span_backgrounds_and_padding() {
        let engine = engine();
        let bg = |node, color| {
            Some(nsh_core::TextBackground {
                color: Color(color),
                radius: px(2.0),
                node,
                top: Default::default(),
                bottom: Default::default(),
            })
        };
        let body = plain(14.0);
        let up = ResolvedTextStyle {
            font_size: px(10.0),
            baseline_shift: px(6.0),
            background: bg(1, 0xff00_00ff),
            ..body
        };
        let normal = ResolvedTextStyle {
            background: bg(2, 0x00ff_00ff),
            ..body
        };
        // Shifted span starts the line; the unshifted span's background must
        // stay anchored to the line baseline rather than the first run's.
        let t = text(&[("sup", up), ("base", normal)]);
        let (_, layout) = layout_of(&engine, &t, None);
        let win = layout.downcast::<WinLayout>().expect("WinLayout");
        let base = (win.lines[0].info.y + win.lines[0].info.ascender).0;
        let mut rects = Vec::new();
        win.background_rects(&t, |x, y, w, h, _, c| rects.push((x, y, w, h, c)));
        assert_eq!(rects.len(), 2, "{rects:?}");
        let sup_rect = rects.iter().find(|r| r.4 == Color(0xff00_00ff)).unwrap();
        let base_rect = rects.iter().find(|r| r.4 == Color(0x00ff_00ff)).unwrap();
        let sup_run = &win.runs[0];
        let base_run = &win.runs[1];
        let near = |a: f32, b: f32| (a - b).abs() < 0.02;
        assert!(near(sup_run.baseline, base - 6.0));
        assert!(near(base_run.baseline, base));
        assert!(near(sup_rect.1, sup_run.baseline - sup_run.font.extents.0));
        assert!(near(
            sup_rect.3,
            sup_run.font.extents.0 + sup_run.font.extents.1
        ));
        assert!(near(
            base_rect.1,
            base_run.baseline - base_run.font.extents.0
        ));
        assert!(near(
            base_rect.3,
            base_run.font.extents.0 + base_run.font.extents.1
        ));

        // Padded shifted span: `[U+FFFC]\u{2060}2\u{2060}[U+FFFC]`.
        let mut padded = AttributedText::default();
        padded.push("x", body);
        let pad = nsh_core::geometry::size(px(5.0), px(0.0));
        padded.push_attachment(pad, up);
        padded.push("\u{2060}2\u{2060}", up);
        padded.push_attachment(pad, up);
        padded.push("y", body);
        let (_, layout) = layout_of(&engine, &padded, None);
        let win = layout.downcast::<WinLayout>().expect("WinLayout");
        let base = (win.lines[0].info.y + win.lines[0].info.ascender).0;
        let shifted_run = win
            .runs
            .iter()
            .find(|r| (r.baseline - (base - 6.0)).abs() < 0.02)
            .expect("shifted run");
        let mut rects = Vec::new();
        win.background_rects(&padded, |x, y, w, h, _, c| rects.push((x, y, w, h, c)));
        assert_eq!(rects.len(), 1, "{rects:?}");
        let (_, y, w, h, _) = rects[0];
        assert!(
            w > shifted_run.width() + 8.0,
            "{w} vs {}",
            shifted_run.width()
        );
        assert!(near(y, shifted_run.baseline - shifted_run.font.extents.0));
        assert!(near(
            h,
            shifted_run.font.extents.0 + shifted_run.font.extents.1
        ));
    }

    #[test]
    fn baseline_shift_updates_ink_y_and_paragraph_cut_ellipsis() {
        let engine = engine();
        let body = plain(14.0);
        let up = ResolvedTextStyle {
            baseline_shift: px(14.0),
            ..body
        };
        let t = text(&[("a", body), ("b", up)]);
        let (_, layout) = layout_of(&engine, &t, None);
        let win = layout.downcast::<WinLayout>().expect("WinLayout");
        let shifted = &win.runs[1];
        assert!(
            win.lines[0].ink_y.0 <= shifted.baseline - shifted.font.extents.0 + 0.02,
            "{:?} vs {}",
            win.lines[0].ink_y,
            shifted.baseline - shifted.font.extents.0
        );

        // First paragraph is unshifted; second paragraph starts shifted.
        // The ellipsis ending line 1 must stay on paragraph 1's baseline.
        let mut cut_text = text(&[("First line\n", body), ("Second line", up)]);
        cut_text.max_lines = 1;
        cut_text.ellipsize = EllipsizeMode::Tail;
        let (_, layout) = layout_of(&engine, &cut_text, Some(200.0));
        let win = layout.downcast::<WinLayout>().expect("WinLayout");
        assert_eq!(win.lines.len(), 1);
        let base = (win.lines[0].info.y + win.lines[0].info.ascender).0;
        assert!(
            !win.runs.is_empty(),
            "expected paragraph-cut runs including ellipsis"
        );
        for run in &win.runs {
            assert!(
                (run.baseline - base).abs() < 0.02,
                "ellipsis or first line shifted: {} vs {base}",
                run.baseline
            );
        }
    }

    /// The paragraph's fixed line height is its root strut's, not the line
    /// height of a smaller inline span that happens to start the text.
    #[test]
    fn the_paragraph_line_height_is_the_root_struts() {
        let root = ResolvedTextStyle {
            font_size: px(14.0),
            line_height: px(22.75),
            ..Default::default()
        };
        let small = ResolvedTextStyle {
            font_size: px(12.6),
            line_height: px(20.475),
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
        let engine = engine();
        let measure = |first_small| {
            let t = make(first_small);
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, Some(px(300.0)));
            let baseline = engine
                .first_baseline(&prepared, px(300.0))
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
        assert!((plain_first.0 - 22.75).abs() < 0.01, "{plain_first:?}");
    }

    /// Single-line labels with a fractional line height measure exactly that
    /// height, so ten of them stack as tall as ten Views of the same height
    /// instead of 0.25 pt more each (#4717).
    #[test]
    fn a_fractional_line_height_is_not_rounded_up() {
        let engine = engine();
        let style = ResolvedTextStyle {
            font_size: px(14.0),
            line_height: px(22.75),
            ..Default::default()
        };
        let t = text(&[("A", style)]);
        let size = engine.measure(&engine.prepare(&t), None);
        assert!((size.height.0 - 22.75).abs() < 0.01, "{size:?}");
        assert!((10.0 * size.height.0 - 227.5).abs() < 0.1, "{size:?}");
    }

    #[test]
    fn canvas_keeps_directwrite_advances_while_layout_rounds_up() {
        use nsh_core::canvas::{CanvasFont, measure_line};

        let engine = engine();
        let mut font = CanvasFont::default();
        let mut fractional = false;
        for size in [12.0, 12.5, 13.0] {
            font.size = px(size);
            for sample in ["0", "0 "] {
                let prepared = engine.prepare(&text(&[(sample, font.text_style())]));
                let boxed = engine.measure(&prepared, None).width.0;
                let dwrite = prepared.transient.dwrite.borrow();
                let metrics = DWriteTextEngine::metrics(&dwrite.as_ref().unwrap().layout);
                let advance = metrics.widthIncludingTrailingWhitespace;
                fractional |= advance.fract() != 0.0;
                assert_eq!(boxed, advance.ceil());
                let canvas = measure_line(&engine, &font, sample).0;
                assert!(
                    (canvas - advance).abs() < 0.001,
                    "{sample:?} at {size}: {canvas} vs {advance}"
                );
            }
        }
        assert!(fractional, "the samples must exercise fractional widths");
    }

    /// A text's first baseline (what `align-items: baseline` lines it up
    /// by) is where its first line is drawn, wrapped or not, and grows
    /// with the font.
    #[test]
    fn the_first_baseline_is_the_first_lines() {
        let engine = engine();
        let at_of = |content: &str, size: f32, width: Option<f32>| {
            let t = text(&[(content, plain(size))]);
            let (measured, layout) = layout_of(&engine, &t, width);
            let prepared = engine.prepare(&t);
            let baseline = engine
                .first_baseline(&prepared, measured.width)
                .expect("a first line");
            let line = engine.lines(&layout).remove(0);
            (baseline.0, line.y.0 + line.ascender.0)
        };
        let at = |size, width| at_of("Chat with the world", size, width);
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let (small, drawn) = at(12.0, None);
        assert!(near(small, drawn), "{small} {drawn}");
        let (wrapped, drawn) = at(12.0, Some(30.0));
        assert!(
            near(wrapped, drawn) && near(wrapped, small),
            "{wrapped} {drawn}"
        );
        let (large, _) = at(24.0, None);
        assert!(large > small, "{large} {small}");
        // A first line of only a break has no runs: its own baseline, not
        // the next line's.
        let (broken, drawn) = at_of("\nChat", 12.0, None);
        assert!(
            near(broken, drawn) && near(broken, small),
            "{broken} {drawn}"
        );
    }

    #[test]
    fn max_lines_and_attachments() {
        let engine = engine();
        let style = ResolvedTextStyle::default();
        let mut t = text(&[("Before ", style)]);
        t.push_attachment(nsh_core::geometry::size(px(20.0), px(30.0)), style);
        t.push(
            " after the attachment, and long enough to wrap a few times here.",
            style,
        );
        let prepared = engine.prepare(&t);
        let size = engine.measure(&prepared, Some(px(120.0)));
        let layout = engine.layout(&prepared, size);
        let points = engine.attachments(&layout);
        assert_eq!(points.len(), 1);
        let nsh_core::Point { x, y } = points[0].expect("attachment shown");
        let (x, y) = (x.0, y.0);
        assert!(x > 0.0 && y >= 0.0, "{x}, {y}");
        let lines = engine.lines(&layout);
        assert!(lines[0].height.0 >= 30.0, "{:?}", lines[0]);
        // On the baseline.
        assert!(
            (y + 30.0 - lines[0].ascender.0).abs() < 0.01,
            "{y} {:?}",
            lines[0]
        );

        t.max_lines = 2;
        t.ellipsize = EllipsizeMode::Tail;
        let prepared = engine.prepare(&t);
        let two = engine.measure(&prepared, Some(px(120.0)));
        assert!(two.height < size.height);
        let layout = engine.layout(&prepared, two);
        assert_eq!(engine.lines(&layout).len(), 2);
        let shown = drawn(&t, &layout);
        assert!(shown.chars().count() < t.text.chars().count(), "{shown}");

        let mut t = text(&[("One\ntwo\nthree", style)]);
        t.max_lines = 2;
        t.ellipsize = EllipsizeMode::Tail;
        let prepared = engine.prepare(&t);
        let size = engine.measure(&prepared, Some(px(200.0)));
        let layout = engine.layout(&prepared, size);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 2);
        let l = layout.downcast::<WinLayout>().unwrap();
        // "two" and the ellipsis, which stands for the line break.
        let last: Vec<u32> = l.runs[l.lines[1].runs.clone()]
            .iter()
            .flat_map(|r| r.indices.iter().copied())
            .collect();
        assert!(last.contains(&7), "{last:?}");
        // Measuring again (without the cut) still sees three paragraphs.
        assert_eq!(engine.measure(&prepared, None).height, {
            let p = engine.prepare(&t);
            engine.measure(&p, None).height
        });
    }

    #[test]
    fn head_and_middle_ellipses() {
        let engine = engine();
        let long = "Start of a long line of text that will not fit in the box at all, end";
        for (mode, keeps_start, keeps_end) in [
            (EllipsizeMode::Head, false, true),
            (EllipsizeMode::Middle, true, true),
            (EllipsizeMode::Tail, true, false),
        ] {
            let mut t = text(&[(long, plain(14.0))]);
            t.max_lines = 1;
            t.ellipsize = mode;
            let prepared = engine.prepare(&t);
            let size = engine.measure(&prepared, Some(px(160.0)));
            let layout = engine.layout(&prepared, size);
            let lines = engine.lines(&layout);
            assert_eq!(lines.len(), 1, "{mode:?}");
            assert!(
                (lines[0].x + lines[0].width).0 <= 161.0,
                "{mode:?} {:?}",
                lines[0]
            );
            let shown = drawn(&t, &layout);
            assert_eq!(shown.starts_with("Start"), keeps_start, "{mode:?}: {shown}");
            assert_eq!(shown.ends_with(", end"), keeps_end, "{mode:?}: {shown}");
        }
    }

    fn line_drawn(t: &AttributedText, l: &WinLayout, k: usize) -> String {
        let units: Vec<u16> = t.text.encode_utf16().collect();
        let mut seen = Vec::new();
        for run in &l.runs[l.lines[k].runs.clone()] {
            for &i in run.indices.iter() {
                if seen.last() != Some(&i) {
                    seen.push(i);
                }
            }
        }
        seen.iter()
            .filter_map(|&i| units.get(i as usize))
            .map(|&u| char::from_u32(u32::from(u)).unwrap_or('?'))
            .collect()
    }

    fn line_indices(l: &WinLayout, k: usize) -> Vec<u32> {
        l.runs[l.lines[k].runs.clone()]
            .iter()
            .flat_map(|r| r.indices.iter().copied())
            .collect()
    }

    #[test]
    fn multiline_head_and_middle_ellipses() {
        let engine = engine();
        let long = "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma, end";
        let width = px(150.0);
        for max_lines in [2u32, 3] {
            let mut full_t = text(&[(long, plain(14.0))]);
            let full_p = engine.prepare(&full_t);
            let full_size = engine.measure(&full_p, Some(width));
            let full_layout = engine.layout(&full_p, full_size);
            let full_win = full_layout.downcast::<WinLayout>().unwrap();
            assert!(
                full_win.lines.len() > max_lines as usize,
                "fixture must exceed {max_lines} lines: {}",
                full_win.lines.len()
            );
            let last = max_lines as usize - 1;
            let last_orig_start = full_win.lines[last].info.start;
            let text_len = long.encode_utf16().count() as u32;

            for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
                full_t.max_lines = max_lines;
                full_t.ellipsize = mode;
                let p = engine.prepare(&full_t);
                let size = engine.measure(&p, Some(width));
                let layout = engine.layout(&p, size);
                let l = layout.downcast::<WinLayout>().unwrap();
                assert_eq!(
                    l.lines.len(),
                    max_lines as usize,
                    "{mode:?} max={max_lines}"
                );
                // Prefix lines must match the uncut layout without reflowing.
                for k in 0..last {
                    assert_eq!(
                        l.lines[k].info.start, full_win.lines[k].info.start,
                        "{mode:?} max={max_lines} line={k}"
                    );
                    assert_eq!(
                        l.lines[k].info.end, full_win.lines[k].info.end,
                        "{mode:?} max={max_lines} line={k}"
                    );
                    assert_eq!(
                        line_drawn(&full_t, l, k),
                        line_drawn(&full_t, full_win, k),
                        "{mode:?} max={max_lines} line={k}"
                    );
                    assert!(
                        (l.lines[k].info.width - full_win.lines[k].info.width)
                            .0
                            .abs()
                            < 0.01,
                        "{mode:?} max={max_lines} line={k}"
                    );
                }
                let last_info = &l.lines[last].info;
                assert!(
                    (last_info.x + last_info.width).0 <= width.0 + 1.0,
                    "{mode:?} max={max_lines} {last_info:?}"
                );
                assert_eq!(
                    (last_info.start, last_info.end),
                    (last_orig_start, text_len),
                    "{mode:?} max={max_lines}"
                );
                let indices = line_indices(l, last);
                let last_text = line_drawn(&full_t, l, last);
                assert!(
                    last_text.ends_with(", end"),
                    "{mode:?} max={max_lines}: {last_text:?}"
                );
                assert_eq!(
                    indices[0], last_orig_start,
                    "{mode:?} max={max_lines}: {indices:?}"
                );
                assert_eq!(
                    *indices.last().unwrap(),
                    text_len - 1,
                    "{mode:?} max={max_lines}: {indices:?}"
                );
                assert!(
                    indices.windows(2).any(|w| w[1] > w[0] + 1),
                    "expected omitted gap in {mode:?} max={max_lines}: {indices:?}"
                );
                if mode == EllipsizeMode::Head {
                    assert!(
                        indices[1] > last_orig_start + 1,
                        "head must omit start of last line: {indices:?}"
                    );
                } else {
                    assert_eq!(
                        indices[1],
                        last_orig_start + 1,
                        "middle must keep start of last line: {indices:?}"
                    );
                }
                // Hit testing and range_rects operate in original UTF-16 offsets.
                let hit_y = (last_info.y + last_info.height * 0.5).0;
                let hit_end = l.hit_test((last_info.x + last_info.width).0, hit_y);
                assert_eq!(hit_end.offset, text_len, "{mode:?} max={max_lines}");
                let hit_start = l.hit_test(last_info.x.0, hit_y);
                assert_eq!(
                    hit_start.offset, last_orig_start,
                    "{mode:?} max={max_lines}"
                );
                let mut suffix_rects = Vec::new();
                l.range_rects((text_len - 5, text_len), |x, y, w, h| {
                    suffix_rects.push((x, y, w, h));
                });
                assert!(!suffix_rects.is_empty(), "{mode:?} max={max_lines}");
                assert!(
                    (suffix_rects[0].1 - last_info.y.0).abs() < 0.01,
                    "{mode:?} max={max_lines}: {suffix_rects:?}"
                );
                let mut prefix_rects = Vec::new();
                l.range_rects((0, 5), |x, y, w, h| {
                    prefix_rects.push((x, y, w, h));
                });
                assert!(!prefix_rects.is_empty(), "{mode:?} max={max_lines}");
                assert!(prefix_rects[0].1.abs() < 0.01, "{mode:?} max={max_lines}");
            }
        }
    }

    #[test]
    fn multiline_head_and_middle_multi_paragraph() {
        let engine = engine();
        let src = "First\nSecond paragraph content\nThird end";
        let second_start = src.find("Second").unwrap() as u32;
        let third_start = src.find("Third").unwrap() as u32;
        let text_len = src.encode_utf16().count() as u32;

        // Wide box: intervening paragraph(s) omitted without trimming kept paragraphs.
        for max_lines in [1u32, 2] {
            for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
                let mut t = text(&[(src, plain(14.0))]);
                t.max_lines = max_lines;
                t.ellipsize = mode;
                let p = engine.prepare(&t);
                let size = engine.measure(&p, Some(px(400.0)));
                let layout = engine.layout(&p, size);
                let l = layout.downcast::<WinLayout>().unwrap();
                assert_eq!(
                    l.lines.len(),
                    max_lines as usize,
                    "wide {mode:?} max={max_lines}"
                );
                let last = max_lines as usize - 1;
                let indices = line_indices(l, last);
                let last_text = line_drawn(&t, l, last);
                assert!(
                    last_text.ends_with("Third end"),
                    "wide {mode:?} max={max_lines}: {last_text:?}"
                );
                assert!(
                    indices.windows(2).all(|w| w[0] <= w[1]),
                    "wide {mode:?} max={max_lines}: {indices:?}"
                );
                // The synthetic ellipsis glyph carries the start of the omitted range
                // (which is a paragraph separator offset in multi-paragraph middle cuts).
                let ellipsis_pos = if mode == EllipsizeMode::Head {
                    0
                } else if max_lines == 1 {
                    "First".len()
                } else {
                    "Second paragraph content".len()
                };
                assert!(
                    indices
                        .iter()
                        .enumerate()
                        .filter(|&(k, _)| k != ellipsis_pos)
                        .all(|(_, &i)| !is_para_sep(src.as_bytes()[i as usize] as u16)),
                    "no paragraph separator kept in cut line: {indices:?}"
                );
                if max_lines == 2 {
                    assert_eq!(line_drawn(&t, l, 0), "First");
                    assert_eq!(indices[0], second_start);
                } else {
                    assert_eq!(indices[0], 0);
                }
                if mode == EllipsizeMode::Head {
                    assert_eq!(
                        indices[1], third_start,
                        "wide head max={max_lines}: {indices:?}"
                    );
                } else {
                    let expected_prefix = if max_lines == 1 {
                        "First"
                    } else {
                        "Second paragraph content"
                    };
                    assert!(
                        last_text.starts_with(expected_prefix),
                        "wide middle max={max_lines}: {last_text:?}"
                    );
                }
                assert_eq!(*indices.last().unwrap(), text_len - 1);
            }
        }

        // Unbounded width with max_lines < paragraph count matches laid-out height and content.
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[(src, plain(14.0))]);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare(&t);
            let unbounded = engine.measure(&p, None);
            let layout = engine.layout(&p, unbounded);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.lines.len(), 2, "unbounded {mode:?}");
            assert!(
                line_drawn(&t, l, 1).ends_with("Third end"),
                "unbounded {mode:?}"
            );
        }

        // Narrow box: trims within the remaining paragraph(s).
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[(src, plain(14.0))]);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(px(90.0)));
            let layout = engine.layout(&p, size);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.lines.len(), 2, "narrow {mode:?}");
            let last_info = &l.lines[1].info;
            assert!(
                (last_info.x + last_info.width).0 <= 91.0,
                "narrow {mode:?}: {last_info:?}"
            );
            let last_text = line_drawn(&t, l, 1);
            assert!(last_text.ends_with("end"), "narrow {mode:?}: {last_text:?}");
            if mode == EllipsizeMode::Middle {
                assert!(
                    last_text.starts_with("Second"),
                    "narrow middle: {last_text:?}"
                );
            }
        }

        // Trailing newline: wide box at max_lines = 2 falls back to paragraph_cut.
        let trailing = "First\nSecond\n";
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[(trailing, plain(14.0))]);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(px(200.0)));
            let layout = engine.layout(&p, size);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.lines.len(), 2, "trailing wide {mode:?}");
            assert_eq!(line_drawn(&t, l, 0), "First");
            let last_indices = line_indices(l, 1);
            assert!(
                last_indices.contains(&(trailing.len() as u32 - 1)),
                "trailing wide fallback keeps tail ellipsis at trailing break: {last_indices:?}"
            );
        }

        // Trailing newline on a trimmed line stays head/middle instead of tail fallback.
        let trailing_long = "First\nSecond very long line\n";
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[(trailing_long, plain(14.0))]);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(px(80.0)));
            let layout = engine.layout(&p, size);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.lines.len(), 2, "trailing narrow {mode:?}");
            let last_text = line_drawn(&t, l, 1);
            assert!(
                last_text.ends_with("line"),
                "trailing narrow {mode:?}: {last_text:?}"
            );
            if mode == EllipsizeMode::Middle {
                assert!(
                    last_text.starts_with("Sec"),
                    "trailing narrow middle: {last_text:?}"
                );
            }
        }

        // Trailing newline at max_lines = 1 still keeps the second paragraph.
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[(trailing, plain(14.0))]);
            t.max_lines = 1;
            t.ellipsize = mode;
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(px(200.0)));
            let layout = engine.layout(&p, size);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.lines.len(), 1, "trailing max=1 {mode:?}");
            let last_text = line_drawn(&t, l, 0);
            assert!(
                last_text.ends_with("Second"),
                "trailing max=1 {mode:?}: {last_text:?}"
            );
            if mode == EllipsizeMode::Middle {
                assert!(
                    last_text.starts_with("First"),
                    "trailing max=1 middle: {last_text:?}"
                );
            }
        }
    }

    #[test]
    fn multiline_head_and_middle_with_indent() {
        let engine = engine();
        let options = nsh_core::TextOptions::default().indent(Some(px(24.0)));
        // Case A: indent applies to line 0 only (line 1 is a soft-wrapped continuation).
        let wrapped = "Alpha beta gamma delta epsilon zeta eta theta iota kappa end";
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[(wrapped, plain(14.0))]);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare_with(&t, &Default::default(), &options);
            let size = engine.measure(&p, Some(px(140.0)));
            let layout = engine.layout(&p, size);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.lines.len(), 2, "wrapped indent {mode:?}");
            assert!(
                l.lines[0].info.x.0 >= 23.0,
                "line 0 indented: {:?}",
                l.lines[0].info
            );
            assert!(
                l.lines[1].info.x.0 < 1.0,
                "line 1 flush: {:?}",
                l.lines[1].info
            );
            assert!(
                line_drawn(&t, l, 1).ends_with("end"),
                "wrapped indent {mode:?}: {}",
                line_drawn(&t, l, 1)
            );
            assert!(
                (l.lines[1].info.x + l.lines[1].info.width).0 <= 141.0,
                "wrapped indent {mode:?}: {:?}",
                l.lines[1].info
            );
        }

        // Case B: line 1 starts a new indented paragraph.
        let paras = "First\nSecond long paragraph that must be truncated end";
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[(paras, plain(14.0))]);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare_with(&t, &Default::default(), &options);
            let size = engine.measure(&p, Some(px(140.0)));
            let layout = engine.layout(&p, size);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.lines.len(), 2, "para indent {mode:?}");
            assert!(
                l.lines[0].info.x.0 >= 23.0,
                "line 0 indented: {:?}",
                l.lines[0].info
            );
            assert!(
                l.lines[1].info.x.0 >= 23.0,
                "line 1 indented: {:?}",
                l.lines[1].info
            );
            assert!(
                (l.lines[1].info.x + l.lines[1].info.width).0 <= 141.0,
                "para indent {mode:?}: {:?}",
                l.lines[1].info
            );
            let last_text = line_drawn(&t, l, 1);
            assert!(
                last_text.ends_with("end"),
                "para indent {mode:?}: {last_text:?}"
            );
            if mode == EllipsizeMode::Middle {
                assert!(
                    last_text.starts_with("Second"),
                    "para indent middle: {last_text:?}"
                );
            }
        }
    }

    #[test]
    fn multiline_head_and_middle_with_attachments() {
        let engine = engine();
        let style = plain(14.0);
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[("A ", style)]);
            t.push_attachment(nsh_core::geometry::size(px(14.0), px(14.0)), style);
            t.push("\nStart middle words ", style);
            t.push_attachment(nsh_core::geometry::size(px(14.0), px(14.0)), style);
            t.push(" more filler words that get cut out ", style);
            t.push_attachment(nsh_core::geometry::size(px(14.0), px(14.0)), style);
            t.push(" Z", style);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(px(160.0)));
            let layout = engine.layout(&p, size);
            let points = engine.attachments(&layout);
            assert_eq!(points.len(), 3, "{mode:?}");
            assert!(points[0].is_some(), "prefix attachment kept: {mode:?}");
            assert!(points[1].is_none(), "cut attachment dropped: {mode:?}");
            let end_pt = points[2].expect("suffix attachment kept");
            let lines = engine.lines(&layout);
            assert_eq!(lines.len(), 2, "{mode:?}");
            assert!(
                end_pt.y >= lines[1].y - px(1.0) && end_pt.y < lines[1].y + lines[1].height,
                "suffix attachment on line 1: {end_pt:?} vs {:?}",
                lines[1]
            );
        }
    }

    #[test]
    fn multiline_head_and_middle_large_suffix_font() {
        let engine = engine();
        let small = plain(14.0);
        let large = plain(28.0);
        let mut uniform_t = text(&[("First line\nSecond line", small)]);
        uniform_t.max_lines = 2;
        uniform_t.ellipsize = EllipsizeMode::Tail;
        let uniform_h = engine
            .measure(&engine.prepare(&uniform_t), Some(px(200.0)))
            .height;

        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut t = text(&[
                ("First\nSecond line with plenty of small words ", small),
                ("BIG", large),
            ]);
            t.max_lines = 2;
            t.ellipsize = mode;
            let p = engine.prepare(&t);
            let size = engine.measure(&p, Some(px(160.0)));
            let layout = engine.layout(&p, size);
            let lines = engine.lines(&layout);
            assert_eq!(lines.len(), 2, "{mode:?}");
            assert!(
                size.height > uniform_h + px(4.0),
                "{mode:?}: measured height {size:?} should grow past uniform {uniform_h:?}"
            );
            assert!(
                lines[1].height > lines[0].height + px(4.0),
                "{mode:?}: line 1 should grow for large suffix: {lines:?}"
            );
        }
    }

    #[test]
    fn single_line_tail_ellipsis_keeps_partial_following_word() {
        let engine = engine();
        let mut t = text(&[("· 116.204.99.124", plain(13.0))]);
        t.max_lines = 1;
        t.ellipsize = EllipsizeMode::Tail;
        let prepared = engine.prepare(&t);
        let full = engine.measure(&prepared, None);
        let narrow = engine.measure(&prepared, Some(px(full.width.0 * 0.7)));
        let layout = engine.layout(&prepared, narrow);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 1);
        assert!((lines[0].x + lines[0].width).0 <= narrow.width.0 + 1.0);
        let shown = drawn(&t, &layout);
        assert!(
            shown.starts_with("· 116"),
            "single-line ellipsis must truncate inside the following word: {shown:?}"
        );
    }

    #[test]
    fn lines_report_metrics() {
        let engine = engine();
        let t = text(&[("Hx\nsecond line", plain(20.0))]);
        let (_, layout) = layout_of(&engine, &t, None);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 2);
        let (first, second) = (&lines[0], &lines[1]);
        assert_eq!((first.start, first.end), (0, 2));
        assert_eq!((second.start, second.end), (3, 14));
        assert_eq!(first.y, px(0.0));
        assert!((second.y - first.height).0.abs() < 0.01);
        assert!((first.ascender + first.descender - first.height).0.abs() < 0.01);
        assert!(
            first.ascender.0 > 15.0 && first.descender.0 > 3.0,
            "{first:?}"
        );
        let (cap, x) = (first.cap_height.0, first.x_height.0);
        assert!(cap > 11.0 && cap < 16.0 && x > 8.0 && x < cap, "{cap} {x}");
        assert!(second.width > first.width);
    }

    #[test]
    fn alignment() {
        let engine = engine();
        let mut t = text(&[("Short", plain(15.0))]);
        let size = Size::new(px(300.0), px(30.0));
        let x = |t: &AttributedText| {
            let p = engine.prepare(t);
            engine.lines(&engine.layout(&p, size))[0].x.0
        };
        assert!(x(&t) < 1.0);
        t.align = TextAlign::Right;
        assert!(x(&t) > 200.0);
        t.align = TextAlign::Center;
        assert!(x(&t) > 100.0 && x(&t) < 200.0);
        // `auto` in a right-to-left layout is the right side.
        t.align = TextAlign::Auto;
        t.rtl = true;
        assert!(x(&t) > 200.0);
        let mut hebrew = text(&[("שלום", plain(15.0))]);
        assert!(x(&hebrew) > 200.0);
        hebrew.align = TextAlign::Left;
        assert!(x(&hebrew) < 1.0);
    }

    /// CSS's `text-indent`: the first line of every paragraph starts
    /// `indent` in from its leading edge, has that much less room, and a
    /// measure counts it in.
    #[test]
    fn text_indent_starts_each_paragraphs_first_line_in() {
        let engine = engine();
        let t = text(&[(
            "one two three four five six seven eight nine ten\n\
             second paragraph starts here too",
            plain(16.0),
        )]);
        let prepared = |indent: Option<f32>| {
            let options = nsh_core::TextOptions::default().indent(indent.map(px));
            engine.prepare_with(&t, &Default::default(), &options)
        };
        let lines = |indent: Option<f32>, width: Option<f32>| {
            let p = prepared(indent);
            let size = engine.measure(&p, width.map(px));
            engine.lines(&engine.layout(&p, size))
        };
        let flush = lines(None, Some(220.0));
        let indented = lines(Some(30.0), Some(220.0));
        assert!(flush[0].x.0 < 0.5, "flush left by default: {flush:?}");
        assert!(
            (indented[0].x.0 - 30.0).abs() < 0.5,
            "the first line starts 30 in: {indented:?}"
        );
        // The first line has that much less room: one the box leaves 70
        // points holds a word where the flush one holds several.
        let wide = lines(Some(150.0), Some(220.0));
        assert!(
            wide[0].end < flush[0].end,
            "a wider indent holds less text: {wide:?} vs {flush:?}"
        );
        // The line it wraps onto starts at the box's edge, and the first
        // line breaks inside the box the indent leaves it.
        assert!(indented[1].x.0 < 0.5, "a wrapped line: {indented:?}");
        assert!(
            indented[0].x.0 + indented[0].width.0 <= 220.5,
            "the first line breaks inside the box: {indented:?}"
        );
        // The second paragraph's first line starts in too.
        let second = t.text.find('\n').map_or(0, |at| at as u32 + 1);
        let at = indented
            .iter()
            .position(|l| l.start >= second)
            .expect("a second paragraph");
        assert!(
            (indented[at].x.0 - 30.0).abs() < 0.5,
            "the second paragraph's first line: {indented:?}"
        );
        // The margins stand in the layout's text, not in the text's: no run
        // reports one, so selection, copying and hit testing see none.
        let layout = {
            let p = prepared(Some(30.0));
            let size = engine.measure(&p, Some(px(220.0)));
            engine.layout(&p, size)
        };
        let shown = drawn(&t, &layout);
        assert!(!shown.contains('\u{FFFC}'), "{shown:?}");
        assert_eq!(shown, t.text.replace('\n', ""));
        // A measure counts the indent in: the box has to hold the margin
        // beside the line it starts.
        let measured = |indent: Option<f32>| {
            let p = prepared(indent);
            engine.measure(&p, None).width.0
        };
        assert!(
            (measured(Some(30.0)) - measured(None) - 30.0).abs() < 0.5,
            "{} wide indented, {} flush",
            measured(Some(30.0)),
            measured(None)
        );
    }

    /// A justified first line fills the box the indent leaves it.
    #[test]
    fn a_justified_indented_first_line_fills_the_box() {
        let engine = engine();
        let mut t = text(&[(
            "Justified text spreads the spaces of every line but the last one of a paragraph",
            plain(16.0),
        )]);
        t.align = TextAlign::Justify;
        let options = nsh_core::TextOptions::default().indent(px(30.0));
        let p = engine.prepare_with(&t, &Default::default(), &options);
        let size = engine.measure(&p, Some(px(300.0)));
        let lines = engine.lines(&engine.layout(&p, size));
        assert!((lines[0].x.0 - 30.0).abs() < 0.5, "{:?}", lines[0]);
        assert!(
            (lines[0].x.0 + lines[0].width.0 - size.width.0).abs() < 1.0,
            "{:?} {size:?}",
            lines[0]
        );
    }

    /// A right-to-left first line ends the indent before the box's far
    /// edge, its leading edge being the right one.
    #[test]
    fn a_right_to_left_first_line_ends_before_the_indent() {
        let engine = engine();
        let mut t = text(&[(
            "שלום עולם, זהו טקסט ארוך מאוד בעברית שלא נכנס בשורה אחת",
            plain(16.0),
        )]);
        t.rtl = true;
        let options = nsh_core::TextOptions::default().indent(px(30.0));
        let p = engine.prepare_with(&t, &Default::default(), &options);
        let size = engine.measure(&p, Some(px(300.0)));
        let lines = engine.lines(&engine.layout(&p, size));
        assert!(
            (lines[0].x.0 + lines[0].width.0 - (size.width.0 - 30.0)).abs() < 0.5,
            "{:?} {size:?}",
            lines[0]
        );
        assert!(
            lines[1].x.0 + lines[1].width.0 > size.width.0 - 0.5,
            "{:?}",
            lines[1]
        );
    }

    /// A `fontFamily` list sets text in its first family the system has,
    /// the others it has its fallback. (Registered families take part too:
    /// `registered_fonts_lay_out`, as registering is process-wide.)
    #[test]
    fn a_family_list_falls_back_to_its_other_families() {
        let engine = engine();
        let style = |family: &str| ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new(family)),
            font_size: px(20.0),
            ..Default::default()
        };
        let face = engine.face(&style("No Such Family, Consolas, Segoe UI"));
        assert_eq!(face.name.to_string(), "Consolas");
        assert!(!face.custom);
        assert!(face.fallback.is_some());
        assert!(engine.face(&style("Consolas")).fallback.is_none());
        // Laid out with the fallback.
        let t = text(&[(
            "Consolas → 中文",
            style("Consolas, Segoe UI, Microsoft YaHei"),
        )]);
        let size = engine.measure(&engine.prepare(&t), None);
        assert!(size.width.0 > 0.0);
    }

    #[test]
    #[ignore = "requires excluded OFL-1.1 font fixture"]
    fn registered_fonts_lay_out() {
        let engine = engine();
        let data = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/gallery/fonts/Pacifico-Regular.ttf"),
        )
        .expect("OFL font fixture");
        let data = data.as_slice();
        let style = ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new("Pacifico")),
            font_size: px(20.0),
            ..Default::default()
        };
        let t = text(&[("Custom fonts", style)]);
        let before = engine.measure(&engine.prepare(&t), None);
        assert!(engine.face(&style).presentation.get().is_none());
        let emoji = text(&[("⚽", style)]);
        let stack_has_registered_font = || {
            layout_of(&engine, &emoji, None);
            // Calling face() could clear the cache if a parallel test registered a font.
            let faces = engine.faces.borrow();
            let face = &faces[&(style.font_family, style.font_weight, style.italic)];
            let stack = face.presentation.get().unwrap();
            stack.0.iter().any(|family| family.custom)
        };
        assert!(!stack_has_registered_font());
        engine.register_font(data).expect("registered");
        assert!(stack_has_registered_font());
        assert!(engine.register_font(b"not a font").is_err());
        let prepared = engine.prepare(&t);
        let after = engine.measure(&prepared, None);
        assert_ne!(before, after);
        assert!(engine.face(&style).custom);
        // Pacifico is tall: its lines are more than 1.5 ems.
        assert!(after.height > px(30.0), "{after:?}");
        // A registered family in a list, with installed ones as its fallback.
        let listed = ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new(
                "No Such Family, Pacifico, Consolas",
            )),
            ..style
        };
        let face = engine.face(&listed);
        assert_eq!(face.name.to_string(), "Pacifico");
        assert!(face.custom);
        assert!(face.fallback.is_some());
        an_inline_system_span_is_set_in_the_system_collection(&engine);
        a_registered_font_works_in_span_fallback_chains(&engine);
    }

    fn run_family_name(face: &IDWriteFontFace) -> Option<String> {
        // SAFETY: COM calls on a live font face.
        unsafe {
            let face3: IDWriteFontFace3 = face.cast().ok()?;
            let names = face3.GetFamilyNames().ok()?;
            localized_name(&names)
        }
    }

    fn family_at_utf16(layout: &WinLayout, offset: u32) -> Option<String> {
        layout.runs.iter().find_map(|run| {
            run.indices
                .contains(&offset)
                .then(|| run_family_name(&run.font.face.0))
                .flatten()
        })
    }

    fn glyph_at_utf16(layout: &WinLayout, offset: u32) -> Option<u16> {
        layout.runs.iter().find_map(|run| {
            let idx = run.indices.iter().position(|&i| i == offset)?;
            run.glyphs.get(idx).copied()
        })
    }

    fn system_fallback_family(
        engine: &DWriteTextEngine,
        system: &IDWriteFontCollection,
        base_name: &str,
        ch: char,
    ) -> Option<String> {
        // SAFETY: COM calls on live objects with local out values.
        let fallback = unsafe { engine.factory.GetSystemFontFallback().ok()? };
        let mut units = [0u16; 2];
        let len = ch.encode_utf16(&mut units).len() as u32;
        let source: IDWriteTextAnalysisSource = FallbackProbe { units, len }.into();
        let base = HSTRING::from(base_name);
        let mut mapped_len = 0u32;
        let mut mapped_font: Option<IDWriteFont> = None;
        let mut scale = 1.0f32;
        // SAFETY: as above; `source` holds `units` for the call.
        unsafe {
            fallback
                .MapCharacters(
                    &source,
                    0,
                    len,
                    Some(system),
                    &base,
                    DWRITE_FONT_WEIGHT(400),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    &mut mapped_len,
                    &mut mapped_font,
                    &mut scale,
                )
                .ok()?;
        }
        dwrite_family_name(&mapped_font?)
    }

    fn find_fallback_pair(
        engine: &DWriteTextEngine,
        avoid_system_match: bool,
    ) -> Option<(String, String, String, char)> {
        let system = engine.system.as_ref()?;
        let primaries = [
            "Impact",
            "Arial",
            "Georgia",
            "Courier New",
            "Consolas",
            "Times New Roman",
            "Segoe UI",
        ];
        let fallbacks = [
            "Consolas",
            "Times New Roman",
            "Georgia",
            "Courier New",
            "Segoe UI",
            "Segoe UI Symbol",
            "Microsoft YaHei",
            "SimSun",
            "Arial",
        ];
        let chars = [
            '\u{2500}', '\u{2502}', '\u{25A0}', '\u{25CF}', '\u{2190}', '\u{2192}', '\u{2260}',
            '\u{2264}', '\u{03B1}', '\u{03A9}', '\u{0416}', '\u{4E2D}',
        ];
        for p in primaries {
            let Some(p_font) = find_matching_font(system, p, 400, false) else {
                continue;
            };
            let Some(p_name) = dwrite_family_name(&p_font) else {
                continue;
            };
            if !font_has_char(&p_font, u32::from('A')) {
                continue;
            }
            for ch in chars {
                if font_has_char(&p_font, u32::from(ch)) {
                    continue;
                }
                let sys_fb = avoid_system_match
                    .then(|| system_fallback_family(engine, system, &p_name, ch))
                    .flatten();
                let mut chosen: Vec<String> = Vec::new();
                for f in fallbacks {
                    let Some(f_font) = find_matching_font(system, f, 400, false) else {
                        continue;
                    };
                    let Some(f_name) = dwrite_family_name(&f_font) else {
                        continue;
                    };
                    if f_name.eq_ignore_ascii_case(&p_name)
                        || !font_has_char(&f_font, u32::from(ch))
                        || chosen.iter().any(|c| c.eq_ignore_ascii_case(&f_name))
                    {
                        continue;
                    }
                    if chosen.is_empty()
                        && avoid_system_match
                        && sys_fb
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(&f_name))
                    {
                        continue;
                    }
                    chosen.push(f_name);
                    if chosen.len() == 2 {
                        let f2 = chosen.pop()?;
                        let f1 = chosen.pop()?;
                        return Some((p_name, f1, f2, ch));
                    }
                }
            }
        }
        None
    }

    #[test]
    fn per_span_font_fallback_chains() {
        let engine = engine();
        let Some((p, f1, f2, ch)) = find_fallback_pair(&engine, false) else {
            eprintln!("no suitable (primary, fallback1, fallback2, char) tuple found: skipped");
            return;
        };
        let style = |family: &str| ResolvedTextStyle {
            font_family: Some(FontFamily::new(family)),
            font_size: px(20.0),
            ..Default::default()
        };
        let chunk = format!("A{ch}");
        let mut t = text(&[
            (&chunk, style(&format!("{p}, {f1}"))),
            (&chunk, style(&format!("{p}, {f2}"))),
        ]);
        t.paragraph_strut = Some(style("Segoe UI"));
        let (_, layout) = layout_of(&engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        let fam = |offset| family_at_utf16(l, offset).unwrap_or_default();
        assert!(fam(0).eq_ignore_ascii_case(&p), "{} vs {p}", fam(0));
        assert!(fam(1).eq_ignore_ascii_case(&f1), "{} vs {f1}", fam(1));
        assert!(fam(2).eq_ignore_ascii_case(&p), "{} vs {p}", fam(2));
        assert!(fam(3).eq_ignore_ascii_case(&f2), "{} vs {f2}", fam(3));
    }

    #[test]
    fn root_fallback_does_not_bleed_into_other_spans() {
        let engine = engine();
        let Some((p, f1, f2, ch)) = find_fallback_pair(&engine, true) else {
            eprintln!("no suitable (primary, fallback1, fallback2, char) tuple found: skipped");
            return;
        };
        let style = |family: &str| ResolvedTextStyle {
            font_family: Some(FontFamily::new(family)),
            font_size: px(20.0),
            ..Default::default()
        };
        let root = style(&format!("{p}, {f1}"));
        let chunk = format!("A{ch}");
        let mut t = text(&[
            (&chunk, root),
            (&chunk, style(&format!("{p}, {f2}"))),
            (&chunk, style(&p)),
        ]);
        t.paragraph_strut = Some(root);
        let (_, layout) = layout_of(&engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        let fam = |offset| family_at_utf16(l, offset).unwrap_or_default();
        assert!(fam(0).eq_ignore_ascii_case(&p), "{} vs {p}", fam(0));
        assert!(fam(1).eq_ignore_ascii_case(&f1), "{} vs {f1}", fam(1));
        assert!(fam(2).eq_ignore_ascii_case(&p), "{} vs {p}", fam(2));
        assert!(fam(3).eq_ignore_ascii_case(&f2), "{} vs {f2}", fam(3));
        assert!(fam(4).eq_ignore_ascii_case(&p), "{} vs {p}", fam(4));
        let plain_fb = fam(5);
        assert!(!plain_fb.is_empty());
        assert!(
            !plain_fb.eq_ignore_ascii_case(&f1),
            "root fallback {f1} bled into plain span ({plain_fb})"
        );
        assert!(!plain_fb.eq_ignore_ascii_case(&p), "{plain_fb} vs {p}");
    }

    #[test]
    fn unlisted_glyphs_still_use_system_fallback() {
        let engine = engine();
        let Some(system) = engine.system.as_ref() else {
            return;
        };
        let (Some(impact), Some(georgia)) = (
            find_matching_font(system, "Impact", 400, false),
            find_matching_font(system, "Georgia", 400, false),
        ) else {
            eprintln!("Impact or Georgia is not installed: skipped");
            return;
        };
        if !font_has_char(&impact, u32::from('A'))
            || font_has_char(&impact, u32::from('中'))
            || font_has_char(&georgia, u32::from('中'))
            || font_has_char(&impact, u32::from('文'))
            || font_has_char(&georgia, u32::from('文'))
        {
            eprintln!("Impact/Georgia CJK coverage differs from expected: skipped");
            return;
        }
        let style = |family: &str| ResolvedTextStyle {
            font_family: Some(FontFamily::new(family)),
            font_size: px(20.0),
            ..Default::default()
        };
        let mut t = text(&[("A中文", style("Impact, Georgia"))]);
        t.paragraph_strut = Some(style("Segoe UI"));
        let (_, layout) = layout_of(&engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        let fam = |offset| family_at_utf16(l, offset).unwrap_or_default();
        assert!(fam(0).eq_ignore_ascii_case("Impact"), "{}", fam(0));
        for (offset, ch) in [(1, '中'), (2, '文')] {
            let f = fam(offset);
            assert!(!f.is_empty(), "no font for {ch}");
            assert!(!f.eq_ignore_ascii_case("Impact"), "{ch} used {f}");
            assert!(!f.eq_ignore_ascii_case("Georgia"), "{ch} used {f}");
            assert_ne!(glyph_at_utf16(l, offset), Some(0), "tofu glyph for {ch}");
        }
    }

    /// Registered fonts work as both primary and fallback inside inline spans
    /// when a paragraph uses per-span fallback chains.
    ///
    /// Part of `registered_fonts_lay_out`, after it registers Pacifico.
    fn a_registered_font_works_in_span_fallback_chains(engine: &DWriteTextEngine) {
        let family = |name: &str| ResolvedTextStyle {
            font_family: Some(FontFamily::new(name)),
            font_size: px(20.0),
            ..Default::default()
        };
        let custom = engine.custom().expect("custom collection");
        let system = engine.system.as_ref().expect("system collection");
        let pacifico = find_matching_font(&custom, "Pacifico", 400, false).expect("Pacifico");
        let consolas = find_matching_font(system, "Consolas", 400, false).expect("Consolas");
        let ch = [
            '\u{2500}', '\u{2502}', '\u{2190}', '\u{2192}', '\u{2260}', '\u{03B1}', '\u{0416}',
        ]
        .into_iter()
        .find(|&c| {
            !font_has_char(&pacifico, u32::from(c)) && font_has_char(&consolas, u32::from(c))
        })
        .expect("character missing from Pacifico and present in Consolas");
        let chunk = format!("A{ch}");
        let mut t = text(&[(&chunk, family("Pacifico, Consolas"))]);
        t.paragraph_strut = Some(family("Segoe UI"));
        let (_, layout) = layout_of(engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        assert_eq!(family_at_utf16(l, 0).as_deref(), Some("Pacifico"));
        assert_eq!(family_at_utf16(l, 1).as_deref(), Some("Consolas"));

        // System primary with registered Pacifico as fallback, including ASCII
        // when the primary font lacks it (for example an icon or symbol font).
        let primaries = [
            "Segoe MDL2 Assets",
            "Segoe Fluent Icons",
            "Marlett",
            "Symbol",
            "Impact",
            "Consolas",
            "Times New Roman",
        ];
        let chars = [
            'A', 'g', 'e', '\u{00E9}', '\u{0101}', '\u{0142}', '\u{20AC}',
        ];
        let pair = primaries.into_iter().find_map(|p| {
            let font = find_matching_font(system, p, 400, false)?;
            let p_name = dwrite_family_name(&font)?;
            let c = chars.into_iter().find(|&c| {
                !font_has_char(&font, u32::from(c)) && font_has_char(&pacifico, u32::from(c))
            })?;
            Some((p_name, c))
        });
        let (p_name, c) = pair.expect("system font lacking a glyph Pacifico provides");
        let mut t = text(&[(&c.to_string(), family(&format!("{p_name}, Pacifico")))]);
        t.paragraph_strut = Some(family("Segoe UI"));
        let (_, layout) = layout_of(engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        assert_eq!(
            family_at_utf16(l, 0).as_deref(),
            Some("Pacifico"),
            "primary={p_name}, char={c:?}"
        );
    }

    /// An inline span whose family is a system font is looked up in the
    /// system collection, not the registered one the paragraph came from.
    ///
    /// Part of `registered_fonts_lay_out`, after it registers Pacifico:
    /// registering is process-wide, so a test of its own registering the font
    /// in parallel would change what that test measures before registering.
    fn an_inline_system_span_is_set_in_the_system_collection(engine: &DWriteTextEngine) {
        let family = |name: &str| ResolvedTextStyle {
            font_family: Some(nsh_core::FontFamily::new(name)),
            font_size: px(20.0),
            ..Default::default()
        };
        let width = |t: &AttributedText| engine.measure(&engine.prepare(t), None).width.0;
        // Consolas is monospaced: its span keeps its own advance widths only
        // when the layout sets the system collection for the span, because a
        // family name is looked up in the collection in force.
        let text_w = width(&text(&[("x", family("Pacifico"))]));
        let mono_w = width(&text(&[("mmmmmmmm", family("Consolas"))]));
        let mixed_w = width(&text(&[
            ("x", family("Pacifico")),
            ("mmmmmmmm", family("Consolas")),
        ]));
        assert!(
            (mixed_w - (text_w + mono_w)).abs() < 0.5,
            "mixed {mixed_w}, parts {text_w} + {mono_w}"
        );
    }

    #[test]
    fn fallback_fonts_keep_the_line_height() {
        let engine = engine();
        let h = |s: &str| {
            engine
                .measure(&engine.prepare(&text(&[(s, plain(16.0))])), None)
                .height
        };
        let latin = h("Grace");
        assert_eq!(h("Grace你好世界"), latin, "CJK");
        assert_eq!(h("Grace😀"), latin, "emoji");
    }

    #[test]
    fn emoji_have_color_layers() {
        let engine = engine();
        let t = text(&[("a😀", plain(16.0))]);
        let (_, layout) = layout_of(&engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        assert!(l.runs.iter().any(|r| r.layers.is_some()));
    }

    #[test]
    fn empty_text_has_one_line() {
        let engine = engine();
        let t = AttributedText::default();
        let (size, layout) = layout_of(&engine, &t, Some(100.0));
        assert_eq!(size.width, px(0.0));
        assert!(size.height > px(10.0));
        assert_eq!(engine.lines(&layout).len(), 1);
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
        let engine = engine();
        let style = plain(15.0);
        let code = ResolvedTextStyle {
            font_size: px(13.0),
            background: Some(nsh_core::TextBackground {
                color: Color(0xeeee_eeff),
                radius: px(4.0),
                node: 4,
                top: Default::default(),
                bottom: Default::default(),
            }),
            ..style
        };
        let t = text(&[("Run ", style), ("cargo test --all", code), (" now", style)]);
        let boxes = |width: Option<f32>| {
            let (size, layout) = layout_of(&engine, &t, width);
            let l = layout.downcast::<WinLayout>().unwrap();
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

    /// A selectable text whose content changes loses its selection, and is
    /// no longer the text the selection's keys go to.
    #[test]
    fn new_content_ends_the_selection_and_its_keys() {
        let engine = engine();
        let selectable = |s: &str| {
            let mut t = text(&[(s, plain(15.0))]);
            t.selectable = Some(true);
            Arc::new(t)
        };
        let view = NshView::new(7, nsh_core::ViewKind::Text);
        let show = |t: &Arc<AttributedText>| {
            let (size, layout) = layout_of(&engine, t, None);
            set(
                &view,
                t,
                &layout,
                Bounds::new(nsh_core::Point::default(), size),
            );
        };
        let selected = || SELECTED.with_borrow(|s| s.as_ref().map(|(_, v)| v.clone()));
        let first = selectable("Hello selectable world");
        show(&first);
        select(1, &view, Some((1, 9)));
        assert!(selected() == Some(view.clone()));
        // The same content again (another style, say) keeps it.
        show(&selectable("Hello selectable world"));
        assert_eq!(view_selection(&view).unwrap().range.get(), Some((1, 9)));
        assert!(selected() == Some(view.clone()));
        show(&selectable("Other words"));
        assert_eq!(view_selection(&view).unwrap().range.get(), None);
        assert!(selected().is_none(), "no text holds the selection's keys");
        // And a selection made again is cleared as any other.
        select(1, &view, Some((0, 5)));
        assert!(selected() == Some(view.clone()));
        clear_selected();
        assert!(selected().is_none());
    }

    #[test]
    fn carets_and_highlights() {
        let engine = engine();
        let style = plain(15.0);
        let t = text(&[("First line here\nsecond", style)]);
        let (size, layout) = layout_of(&engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        assert_eq!(l.lines.len(), 2);
        let at = |x: f32, y: f32| l.hit_test(x, y).offset;
        assert_eq!(at(-5.0, 2.0), 0);
        assert_eq!(at((size.width + px(20.0)).0, 2.0), 15);
        // Below the text: the last line.
        assert_eq!(
            at((size.width + px(20.0)).0, (size.height + px(50.0)).0),
            22
        );
        let mid = at((size.width / 2.0).0, 2.0);
        assert!(mid > 3 && mid < 12, "{mid}");
        // Nearest glyph edge: just right of a glyph's start is before it.
        let g = l.line_glyphs(&l.lines[0]).nth(2).unwrap();
        assert_eq!(at(g.x + g.width * 0.2, 2.0), g.index);
        assert_eq!(at(g.x + g.width * 0.8, 2.0), g.index + 1);
        assert_eq!(l.char_at(g.x + g.width * 0.5, 2.0), Some(g.index));

        let mut rects = Vec::new();
        l.range_rects((6, 19), |x, y, w, h| rects.push((x, y, w, h)));
        // "line here" on the first line, "sec" on the second.
        assert_eq!(rects.len(), 2, "{rects:?}");
        assert!(rects[0].0 > 0.0 && rects[0].1 == 0.0);
        assert!(rects[1].0.abs() < 0.01);
        assert!(rects[1].1 >= rects[0].3);

        let mut rtl = text(&[("שלום עולם", style)]);
        rtl.rtl = true;
        let (size, layout) = layout_of(&engine, &rtl, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        // Right to left: the right edge is the start.
        assert_eq!(l.hit_test((size.width + px(5.0)).0, 2.0).offset, 0);
        assert_eq!(l.hit_test(-5.0, 2.0).offset, 9);
    }

    #[test]
    fn hit_testing_through_the_engine() {
        let engine = engine();
        let t = text(&[("The quick brown fox jumps over the lazy dog", plain(15.0))]);
        let (size, layout) = layout_of(&engine, &t, Some(90.0));
        let lines = engine.lines(&layout);
        assert!(lines.len() > 2);
        let far = size.width.0 + 50.0;
        // Past the end of a wrapped line: its end, upstream; the caret
        // box is on that line.
        let p = engine.hit_test(&layout, nsh_core::geometry::point(Points(far), lines[0].y));
        assert_eq!(p.offset, lines[0].end);
        assert_eq!(p.affinity, Affinity::Upstream);
        let caret = engine.caret_rect(&layout, p).unwrap();
        assert_eq!(caret.origin.y, lines[0].y);
        assert_eq!(caret.size.height, lines[0].height);
        assert_eq!(caret.size.width, Points(0.0));
        // The same offset downstream is the start of the next line.
        let next = engine
            .caret_rect(
                &layout,
                TextPosition::new(lines[1].start, Affinity::Downstream),
            )
            .unwrap();
        assert_eq!(next.origin.y, lines[1].y);
        // The last line ends the text, downstream.
        let last = lines.last().unwrap();
        let p = engine.hit_test(&layout, nsh_core::geometry::point(Points(far), last.y));
        assert_eq!(p.offset, last.end);
        assert_eq!(p.affinity, Affinity::Downstream);
        // A range across lines appends one box per line, through the
        // first line's end, and an empty one nothing.
        let origin = nsh_core::geometry::point(Points(0.0), Points(0.0));
        let mut out = vec![Bounds::new(origin, Size::new(Points(0.0), Points(0.0)))];
        engine.range_rects(&layout, 2..lines[1].end - 1, &mut out);
        assert_eq!(out.len(), 3);
        assert_eq!(out[1].origin.y, lines[0].y);
        assert_eq!(out[2].origin.y, lines[1].y);
        engine.range_rects(&layout, 4..4, &mut out);
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn hard_breaks_keep_the_caret_before_them() {
        let engine = engine();
        let t = text(&[("ab\ncd", plain(15.0))]);
        let (size, layout) = layout_of(&engine, &t, None);
        let lines = engine.lines(&layout);
        assert_eq!(lines.len(), 2);
        let far = nsh_core::geometry::point(size.width + px(30.0), px(1.0));
        let p = engine.hit_test(&layout, far);
        assert_eq!(p, TextPosition::new(2, Affinity::Downstream));
        let c = engine.caret_rect(&layout, p).unwrap();
        assert_eq!(c.origin.y, lines[0].y);
        // Another layout type: nothing.
        let other = TextLayout(Arc::new(0u8));
        assert_eq!(
            engine.hit_test(&other, nsh_core::geometry::point(px(0.0), px(0.0))),
            TextPosition::default()
        );
        assert!(engine.caret_rect(&other, p).is_none());
    }

    #[test]
    fn light_text_keeps_the_system_gamma() {
        assert_eq!(eased_gamma(2.0, 1.8, 0.0), 1.8);
        assert_eq!(eased_gamma(2.0, 1.8, 1.0), 2.0);
        assert_eq!(eased_gamma(2.2, 2.2, 0.0), 2.2);
    }

    #[test]
    fn light_text_eases_gamma_and_contrast() {
        assert_eq!(light_text_contrast_scale(0.0, 0.0, 0.0), 1.0);
        assert_eq!(light_text_contrast_scale(1.0, 1.0, 1.0), 0.0);
        let green = light_text_contrast_scale(0.42, 0.78, 0.42);
        assert!(green > 0.0 && green < 1.0, "{green}");
    }

    #[test]
    fn rendering_params_use_grayscale_antialiasing_scale_modes_and_floors() {
        let factory = crate::gfx::dwrite();
        // SAFETY: COM calls on the live DirectWrite factory.
        let base = unsafe { factory.CreateRenderingParams() }.unwrap();
        let aliased = unsafe { base.GetRenderingMode() } == DWRITE_RENDERING_MODE_ALIASED
            || !font_smoothing_enabled();

        let params_1x = rendering_params(HWND::default(), 1.0).expect("1x rendering params");
        let params_hidpi = rendering_params(HWND::default(), 1.25).expect("1.25x rendering params");
        // SAFETY: COM calls on live rendering params objects.
        unsafe {
            for (params, expected_mode) in [
                (
                    &params_1x,
                    if aliased {
                        DWRITE_RENDERING_MODE_ALIASED
                    } else {
                        DWRITE_RENDERING_MODE_DEFAULT
                    },
                ),
                (
                    &params_hidpi,
                    if aliased {
                        DWRITE_RENDERING_MODE_ALIASED
                    } else {
                        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC
                    },
                ),
            ] {
                assert!(params.GetGamma() >= MIN_TEXT_GAMMA);
                assert!(params.GetEnhancedContrast() >= MIN_TEXT_CONTRAST);
                let p1: IDWriteRenderingParams1 = params.cast().unwrap();
                assert!(p1.GetGrayscaleEnhancedContrast() >= MIN_TEXT_CONTRAST);
                assert_eq!(params.GetPixelGeometry(), DWRITE_PIXEL_GEOMETRY_FLAT);
                assert_eq!(params.GetClearTypeLevel(), 0.0);
                assert_eq!(params.GetRenderingMode(), expected_mode);
            }
        }
        assert_ne!(params_1x.as_raw(), params_hidpi.as_raw());
        // Cached on repeat calls per scale tier; rebuilt after invalidation.
        let again_1x = rendering_params(HWND::default(), 1.0).unwrap();
        assert_eq!(params_1x.as_raw(), again_1x.as_raw());
        let again_hidpi = rendering_params(HWND::default(), 1.5).unwrap();
        assert_eq!(params_hidpi.as_raw(), again_hidpi.as_raw());
        let gen_before = rendering_params_generation();
        invalidate_rendering_params();
        assert_ne!(rendering_params_generation(), gen_before);
        let rebuilt = rendering_params(HWND::default(), 1.0).unwrap();
        assert_ne!(params_1x.as_raw(), rebuilt.as_raw());
    }

    #[test]
    fn baseline_snap_aligns_device_rows_across_fractional_offsets() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let Some(res) = resources(&gfx) else {
            return;
        };
        // SAFETY: COM call on the live context.
        let brush = unsafe {
            gfx.dc
                .CreateSolidColorBrush(&crate::render::color_f(Color::BLACK), None)
        }
        .unwrap();

        // Axis-aligned transforms snap in device pixels (including fractional
        // M32 and 1.5x DPI); rotated transforms leave Y untouched.
        for (scale, m32, y) in [
            (1.0f32, 0.35f32, 12.992f32),
            (1.5, 0.2, 11.0),
            (1.25, 10.4, 15.107),
        ] {
            let transform = Matrix3x2 {
                M11: 1.0,
                M12: 0.0,
                M21: 0.0,
                M22: 1.0,
                M31: 0.0,
                M32: m32,
            };
            let painter = Painter {
                fill: None,
                dc: &gfx.dc,
                brush: &brush,
                res: &res,
                transform,
                scale,
                px: 1.0 / scale,
            };
            let snapped = painter.snap_y(y);
            let dev_y = (snapped + m32) * scale;
            assert!(
                (dev_y - dev_y.round()).abs() < 1e-4,
                "scale={scale} m32={m32} y={y}: dev_y={dev_y}"
            );
            let x_painter = Painter {
                fill: None,
                transform: Matrix3x2 {
                    M31: m32,
                    M32: 0.0,
                    ..transform
                },
                ..painter
            };
            let snapped_x = x_painter.snap_x(y);
            let dev_x = (snapped_x + m32) * scale;
            assert!(
                (dev_x - dev_x.round()).abs() < 1e-4,
                "scale={scale} m31={m32} x={y}: dev_x={dev_x}"
            );
        }
        let rotated = Painter {
            fill: None,
            dc: &gfx.dc,
            brush: &brush,
            res: &res,
            transform: Matrix3x2 {
                M11: 0.866,
                M12: 0.5,
                M21: -0.5,
                M22: 0.866,
                M31: 0.3,
                M32: 0.3,
            },
            scale: 1.5,
            px: 1.0 / 1.5,
        };
        assert_eq!(rotated.snap_x(12.345), 12.345);
        assert_eq!(rotated.snap_y(12.345), 12.345);

        // End-to-end draw at 1.0x and 1.5x: two fractional view X or Y offsets
        // that round to the same device pixel produce identical pixels.
        let engine = engine();
        let t = Arc::new(text(&[("Hamburgefonstiv 0123456789", plain(14.0))]));
        let (_, layout) = layout_of(&engine, &t, None);
        let l = layout.downcast::<WinLayout>().unwrap();
        let baseline = l.runs[0].baseline;
        let line_x = l.lines[0].info.x.0;
        for scale in [1.0f32, 1.5] {
            let w_px = (220.0 * scale).round() as u32;
            let h_px = (40.0 * scale).round() as u32;
            let render_at = |m31: f32, m32: f32| -> Vec<u8> {
                let props = windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
                        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode:
                            windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0 * scale,
                    dpiY: 96.0 * scale,
                    bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                // SAFETY: COM calls on the live context and bitmaps.
                unsafe {
                    let bmp = gfx
                        .dc
                        .CreateBitmap(
                            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                                width: w_px,
                                height: h_px,
                            },
                            None,
                            0,
                            &props,
                        )
                        .unwrap();
                    gfx.dc.SetTarget(&bmp);
                    gfx.dc.SetDpi(96.0 * scale, 96.0 * scale);
                    gfx.dc
                        .SetTextRenderingParams(rendering_params(HWND::default(), scale).as_ref());
                    gfx.dc.BeginDraw();
                    let transform = Matrix3x2 {
                        M11: 1.0,
                        M12: 0.0,
                        M21: 0.0,
                        M22: 1.0,
                        M31: m31,
                        M32: m32,
                    };
                    gfx.dc.SetTransform(&transform);
                    gfx.dc.Clear(Some(&crate::render::color_f(Color::rgba(
                        255, 255, 255, 255,
                    ))));
                    let painter = Painter {
                        fill: None,
                        dc: &gfx.dc,
                        brush: &brush,
                        res: &res,
                        transform,
                        scale,
                        px: 1.0 / scale,
                    };
                    painter.paint(&t, l, 0.0, 0.0, None);
                    gfx.dc.EndDraw(None, None).unwrap();
                    gfx.dc.SetTarget(None);
                    let read = gfx
                        .dc
                        .CreateBitmap(
                            windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                                width: w_px,
                                height: h_px,
                            },
                            None,
                            0,
                            &windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1 {
                                dpiX: 96.0,
                                dpiY: 96.0,
                                bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ
                                    | windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                                ..props
                            },
                        )
                        .unwrap();
                    read.CopyFromBitmap(None, &bmp, None).unwrap();
                    let mapped = read
                        .Map(windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ)
                        .unwrap();
                    let mut pixels = Vec::with_capacity((w_px * h_px * 4) as usize);
                    for row in 0..h_px {
                        let start = mapped.bits.add((row * mapped.pitch) as usize);
                        pixels.extend_from_slice(std::slice::from_raw_parts(
                            start,
                            (w_px * 4) as usize,
                        ));
                    }
                    read.Unmap().unwrap();
                    pixels
                }
            };
            // Choose an exact integer device origin and perturb X or Y by ±0.2
            // device pixels: all must snap to the same pixel and yield identical pixels.
            let exact_m31 = (8.0f32 / scale) - line_x;
            let exact_m32 = (20.0f32 / scale) - baseline;
            let a = render_at(exact_m31, exact_m32);
            let b = render_at(exact_m31, exact_m32 + 0.2 / scale);
            let c = render_at(exact_m31, exact_m32 - 0.2 / scale);
            let dx_pos = render_at(exact_m31 + 0.2 / scale, exact_m32);
            let dx_neg = render_at(exact_m31 - 0.2 / scale, exact_m32);
            assert_eq!(a, b, "scale={scale} +0.2px Y should snap identically");
            assert_eq!(a, c, "scale={scale} -0.2px Y should snap identically");
            assert_eq!(a, dx_pos, "scale={scale} +0.2px X should snap identically");
            assert_eq!(a, dx_neg, "scale={scale} -0.2px X should snap identically");
        }
    }

    #[test]
    fn prepared_lazily_builds_and_releases_dwrite_state_after_layout() {
        let engine = engine();
        // So that no retained layout expires on a runner that stalls.
        engine.set_hot_reflow_clock(Instant::now());
        let t = text(&[(
            "Lazy DirectWrite state should not sit on resting text nodes",
            plain(14.0),
        )]);
        let prepared = engine.prepare(&t);
        assert!(
            !prepared.has_dwrite(),
            "prepare must not eagerly allocate DirectWrite layout"
        );
        let size = engine.measure(&prepared, Some(px(160.0)));
        assert!(
            prepared.has_dwrite(),
            "measure populates DirectWrite state for subsequent baseline/layout"
        );
        assert!(engine.first_baseline(&prepared, size.width).is_some());
        assert!(
            prepared.has_dwrite(),
            "first_baseline keeps DirectWrite state alive for layout"
        );
        let first = engine.layout(&prepared, size);
        assert!(
            !prepared.has_dwrite(),
            "initial static layout must release DirectWrite COM state once glyph runs are recorded"
        );
        assert_eq!(prepared.lines_capacity(), 0);

        // Width-changing reflow retains DirectWrite state in the hot-reflow
        // cache so live resize frames avoid rebuilding COM layouts.
        let wider = engine.measure(&prepared, Some(px(320.0)));
        assert!(prepared.has_dwrite());
        let second = engine.layout(&prepared, wider);
        assert!(
            prepared.has_dwrite(),
            "width-changing reflow keeps DirectWrite state resident for consecutive resize frames"
        );
        assert!(engine.lines(&first).len() >= engine.lines(&second).len());

        // Re-laying out at the same width (resting) releases immediately.
        let _ = engine.layout(&prepared, wider);
        assert!(
            !prepared.has_dwrite(),
            "same-width re-layout must release DirectWrite state"
        );
        assert_eq!(prepared.lines_capacity(), 0);

        // Short single-line text whose measured intrinsic width stays constant
        // while container `max_width` changes across live-resize steps must
        // still stay cached in the hot-reflow set.
        let short = engine.prepare(&text(&[("Status OK", plain(14.0))]));
        let s0 = engine.measure(&short, Some(px(240.0)));
        let _ = engine.layout(&short, s0);
        assert!(
            !short.has_dwrite(),
            "initial layout of short label releases"
        );
        let s1 = engine.measure(&short, Some(px(320.0)));
        assert_eq!(s0.width, s1.width);
        let _ = engine.layout(&short, s1);
        assert!(
            short.has_dwrite(),
            "changing measure max_width keeps short label cached during live resize"
        );
        let s2 = engine.measure(&short, Some(px(400.0)));
        let _ = engine.layout(&short, s2);
        assert!(short.has_dwrite());
        let s3 = engine.measure(&short, Some(px(400.0)));
        let _ = engine.layout(&short, s3);
        assert!(
            !short.has_dwrite(),
            "repeating the same measure and layout widths releases again"
        );

        // Indented paragraphs (`textIndent`) also defer COM inline objects and release them.
        let mut options = nsh_core::TextOptions::default();
        options.indent = Some(px(24.0));
        let indented = engine.prepare_with(
            &text(&[(
                "First indented paragraph wraps across multiple lines.\nSecond indented paragraph.",
                plain(14.0),
            )]),
            &nsh_core::AttachmentAlignments::default(),
            &options,
        );
        assert!(!indented.has_dwrite());
        let indented_size = engine.measure(&indented, Some(px(180.0)));
        assert!(indented.has_dwrite());
        let laid = engine.layout(&indented, indented_size);
        assert!(!indented.has_dwrite());
        let laid_lines = engine.lines(&laid);
        assert!(laid_lines.len() >= 2);
        assert!(laid_lines[0].x.0 >= 23.0);
    }

    #[test]
    fn hot_reflow_cache_bounds_capacity_and_expires_after_idle() {
        let engine = engine();
        let style = plain(14.0);
        let total = MAX_HOT_REFLOW + 24;
        let nodes: Vec<Prepared> = (0..total)
            .map(|i| {
                let s = format!("Node #{i:03} — Live resize bounded DirectWrite retention test");
                engine.prepare(&text(&[(&s, style)]))
            })
            .collect();

        // Initial static layout leaves zero DirectWrite layouts resident.
        for p in &nodes {
            let m = engine.measure(p, Some(px(180.0)));
            let _ = engine.layout(p, m);
        }
        assert_eq!(nodes.iter().filter(|p| p.has_dwrite()).count(), 0);

        // Width-changing reflow retains at most `MAX_HOT_REFLOW` most recent
        // nodes. The loop stamps each retention touch with a pinned clock:
        // on a busy runner it can outlast `HOT_REFLOW_TTL`, and wall-clock
        // stamps would let early entries expire before the loop ends.
        // A parallel test's font registration would clear `hot_reflow`.
        let _fonts = hold_fonts();
        let reflow_clock = Instant::now();
        engine.set_hot_reflow_clock(reflow_clock);
        for p in &nodes {
            let m = engine.measure(p, Some(px(300.0)));
            let _ = engine.layout(p, m);
        }
        engine.clear_hot_reflow_clock();
        assert_eq!(
            nodes.iter().filter(|p| p.has_dwrite()).count(),
            MAX_HOT_REFLOW,
            "hot-reflow cache must strictly cap resident DirectWrite layouts at MAX_HOT_REFLOW"
        );
        assert!(
            nodes[..24].iter().all(|p| !p.has_dwrite()),
            "oldest evicted nodes must have released DirectWrite state"
        );
        assert!(
            nodes[24..].iter().all(|p| p.has_dwrite()),
            "most recently reflowed nodes stay resident during live resize"
        );

        // Once quiet past `HOT_REFLOW_TTL`, sweeping releases all remaining layouts.
        engine.sweep_hot_reflow_at(reflow_clock + HOT_REFLOW_TTL + Duration::from_millis(1));
        assert_eq!(
            nodes.iter().filter(|p| p.has_dwrite()).count(),
            0,
            "idle expiry must drop hot-reflow layouts back to zero"
        );
        assert!(nodes.iter().all(|p| p.lines_capacity() == 0));
    }

    /// Microbenchmark measuring repeated text reflow (`measure` + `layout`
    /// across cycling widths on mixed CJK/ASCII strings) comparing the
    /// adaptive lazy-release + hot-reflow policy (`ReleasePolicy::Adaptive`)
    /// against always retaining DirectWrite COM state (`ReleasePolicy::Keep`),
    /// plus resting node footprint.
    #[test]
    #[ignore = "microbenchmark; run with cargo test --release -p nsh-platform-windows --lib bench_text_reflow_lazy_release_vs_retained -- --ignored --nocapture"]
    fn bench_text_reflow_lazy_release_vs_retained() {
        use std::hint::black_box;

        let engine = engine();
        let style = plain(14.0);

        let short_t = text(&[("Order Summary #2026-0418 — Status Confirmed", style)]);
        let medium_t = text(&[(
            "Release checklist v2.4: verify layout wrapping, mixed English and 中文 typography, font fallback metrics, and line trimming across narrow and wide desktop containers.",
            style,
        )]);
        let long_t = text(&[(
            "1. Overview: desktop forms and scrollable lists often mount hundreds of static text labels whose DirectWrite layouts are only needed during measure and layout.\n\
             2. Scope: cover single-line labels, wrapped multi-line fields, multi-paragraph notes with mixed CJK/ASCII runs, and tail-ellipsized summaries.\n\
             3. Trade-off: compare repeated container reflow latency when releasing COM layouts at rest while keeping hot-reflow nodes cached versus retaining every layout forever.",
            style,
        )]);
        let mut ellipsized_t = medium_t.clone();
        ellipsized_t.max_lines = 2;
        ellipsized_t.ellipsize = EllipsizeMode::Tail;

        let profiles: [(&str, &AttributedText); 4] = [
            ("short_label", &short_t),
            ("medium_field_cjk_ascii", &medium_t),
            ("long_note_3para", &long_t),
            ("ellipsized_2line", &ellipsized_t),
        ];
        let widths = [
            140.0f32, 180.0, 220.0, 260.0, 320.0, 400.0, 480.0, 360.0, 280.0, 200.0,
        ];
        const REFLOWS: usize = 1000;

        eprintln!("\n=== High-Frequency Text Reflow Benchmark ({REFLOWS} reflows/profile) ===");
        for (name, sample) in profiles {
            let p_rel = engine.prepare(sample);
            let p_keep = engine.prepare(sample);

            let w0 = engine.measure(&p_rel, Some(px(widths[0])));
            black_box(engine.layout(&p_rel, w0));
            let w0k = engine.measure(&p_keep, Some(px(widths[0])));
            black_box(engine.layout_inner(&p_keep, w0k, ReleasePolicy::Keep));

            let mut rel_measure_ns = 0u128;
            let mut rel_layout_ns = 0u128;
            let t_rel = Instant::now();
            for i in 0..REFLOWS {
                let w = px(widths[i % widths.len()]);
                let tm = Instant::now();
                let measured = engine.measure(&p_rel, Some(w));
                rel_measure_ns += tm.elapsed().as_nanos();
                let tl = Instant::now();
                black_box(engine.layout(&p_rel, measured));
                rel_layout_ns += tl.elapsed().as_nanos();
            }
            let rel_total = t_rel.elapsed();

            let mut keep_measure_ns = 0u128;
            let mut keep_layout_ns = 0u128;
            let t_keep = Instant::now();
            for i in 0..REFLOWS {
                let w = px(widths[i % widths.len()]);
                let tm = Instant::now();
                let measured = engine.measure(&p_keep, Some(w));
                keep_measure_ns += tm.elapsed().as_nanos();
                let tl = Instant::now();
                black_box(engine.layout_inner(&p_keep, measured, ReleasePolicy::Keep));
                keep_layout_ns += tl.elapsed().as_nanos();
            }
            let keep_total = t_keep.elapsed();

            let rel_us = rel_total.as_secs_f64() * 1e6 / REFLOWS as f64;
            let keep_us = keep_total.as_secs_f64() * 1e6 / REFLOWS as f64;
            let rel_m_us = rel_measure_ns as f64 / 1e3 / REFLOWS as f64;
            let rel_l_us = rel_layout_ns as f64 / 1e3 / REFLOWS as f64;
            let keep_m_us = keep_measure_ns as f64 / 1e3 / REFLOWS as f64;
            let keep_l_us = keep_layout_ns as f64 / 1e3 / REFLOWS as f64;

            eprintln!(
                "  {name:26} | adaptive     : {:>6.1} us/reflow (measure={:>5.1} layout={:>5.1}) | always_keep  : {:>6.1} us/reflow (measure={:>5.1} layout={:>5.1}) | overhead={:+.1} us ({:.2}x)",
                rel_us,
                rel_m_us,
                rel_l_us,
                keep_us,
                keep_m_us,
                keep_l_us,
                rel_us - keep_us,
                rel_us / keep_us.max(0.001),
            );
            assert!(p_rel.has_dwrite(), "hot reflow keeps layout resident");
            engine.sweep_hot_reflow_at(Instant::now() + HOT_REFLOW_TTL + Duration::from_millis(1));
            assert!(!p_rel.has_dwrite(), "idle sweep drops layout back to 0");
            assert_eq!(p_rel.lines_capacity(), 0);
            assert!(p_keep.has_dwrite());
        }

        const NODES: usize = 1000;
        let samples: Vec<AttributedText> = (0..NODES)
            .map(|i| {
                let s = format!("Item #{i:04} — Standard Widget Component / 列表行 {i:03}");
                text(&[(&s, style)])
            })
            .collect();

        let t_prep = Instant::now();
        let prepared_rel: Vec<Prepared> = samples.iter().map(|s| engine.prepare(s)).collect();
        let prep_ms = t_prep.elapsed().as_secs_f64() * 1e3;
        let resident_after_prepare = prepared_rel.iter().filter(|p| p.has_dwrite()).count();

        let t_lay_rel = Instant::now();
        for p in &prepared_rel {
            let m = engine.measure(p, Some(px(260.0)));
            black_box(engine.layout(p, m));
        }
        let lay_rel_ms = t_lay_rel.elapsed().as_secs_f64() * 1e3;
        let resident_rel = prepared_rel.iter().filter(|p| p.has_dwrite()).count();
        let lines_bytes_rel: usize = prepared_rel
            .iter()
            .map(|p| p.lines_capacity() * std::mem::size_of::<DWRITE_LINE_METRICS>())
            .sum();

        let prepared_keep: Vec<Prepared> = samples.iter().map(|s| engine.prepare(s)).collect();
        let t_lay_keep = Instant::now();
        for p in &prepared_keep {
            let m = engine.measure(p, Some(px(260.0)));
            black_box(engine.layout_inner(p, m, ReleasePolicy::Keep));
        }
        let lay_keep_ms = t_lay_keep.elapsed().as_secs_f64() * 1e3;
        let resident_keep = prepared_keep.iter().filter(|p| p.has_dwrite()).count();
        let lines_bytes_keep: usize = prepared_keep
            .iter()
            .map(|p| p.lines_capacity() * std::mem::size_of::<DWRITE_LINE_METRICS>())
            .sum();

        eprintln!("\n=== Resting Static Text Nodes ({NODES} distinct cells) ===");
        eprintln!(
            "  prepare_only (display:none): {prep_ms:.2} ms | resident_dwrite={resident_after_prepare}/{NODES}"
        );
        eprintln!(
            "  initial_layout adaptive    : {lay_rel_ms:.2} ms | resident_dwrite={resident_rel}/{NODES} | lines_vec_bytes={lines_bytes_rel}"
        );
        eprintln!(
            "  initial_layout always_keep : {lay_keep_ms:.2} ms | resident_dwrite={resident_keep}/{NODES} | lines_vec_bytes={lines_bytes_keep}"
        );
        assert_eq!(resident_after_prepare, 0);
        assert_eq!(resident_rel, 0);
        assert_eq!(lines_bytes_rel, 0);
        assert_eq!(resident_keep, NODES);
    }

    #[test]
    fn dropping_surface_clears_only_its_tls_text_selection() {
        std::thread::spawn(|| {
            let engine = engine();
            let s1 = crate::surface::Surface::new(Default::default());
            let s2 = crate::surface::Surface::new(Default::default());

            let make_text = |id| {
                let view = NshView::new(id, nsh_core::ViewKind::Text);
                let mut t = text(&[("Hello selectable world", plain(15.0))]);
                t.selectable = Some(true);
                let t = Arc::new(t);
                let (size, layout) = layout_of(&engine, &t, None);
                set(
                    &view,
                    &t,
                    &layout,
                    Bounds::new(nsh_core::Point::default(), size),
                );
                view
            };

            let v1 = make_text(101);
            let v2 = make_text(102);

            select(s1.key(), &v1, Some((0, 5)));
            assert!(
                SELECTED
                    .with_borrow(|s| s.as_ref().is_some_and(|(k, v)| *k == s1.key() && *v == v1))
            );

            // Dropping s2 must not clear s1's selection.
            let s2_key = s2.key();
            drop(s2);
            assert!(
                SELECTED
                    .with_borrow(|s| s.as_ref().is_some_and(|(k, v)| *k == s1.key() && *v == v1))
            );

            // Dropping s1 releases its strong NshView from TLS SELECTED.
            drop(s1);
            assert!(SELECTED.with_borrow(|s| s.is_none()));
            assert_eq!(view_selection(&v1).unwrap().range.get(), None);

            // Clearing another key when v2 is selected leaves v2 intact.
            let s3 = crate::surface::Surface::new(Default::default());
            select(s3.key(), &v2, Some((0, 5)));
            clear_selected_for(s2_key);
            assert!(
                SELECTED
                    .with_borrow(|s| s.as_ref().is_some_and(|(k, v)| *k == s3.key() && *v == v2))
            );
            drop(s3);
            assert!(SELECTED.with_borrow(|s| s.is_none()));
        })
        .join()
        .expect("isolated text selection teardown thread panicked");
    }

    fn key_down(vk: u16, ctrl: bool, shift: bool) -> crate::input::KeyEvent {
        crate::input::KeyEvent {
            vk,
            down: true,
            repeat: false,
            modifiers: crate::input::Modifiers {
                ctrl,
                shift,
                ..Default::default()
            },
            scan: 0,
            extended: false,
            sys: false,
            translated: false,
            time: None,
        }
    }

    fn editor_with_selectable_text() -> (std::rc::Rc<crate::surface::Surface>, NshView, u32) {
        use nsh_core::ViewKind;

        let surface = crate::surface::Surface::new(Default::default());
        surface.record_events();
        let engine = engine();
        let text_a = NshView::new(70, ViewKind::Text);
        text_a.state_mut().frame = crate::geom::rect(10.0, 100.0, 300.0, 40.0);
        let mut content = text(&[("Hello selectable world", plain(15.0))]);
        content.selectable = Some(true);
        let content = Arc::new(content);
        let (size, layout) = layout_of(&engine, &content, None);
        set(
            &text_a,
            &content,
            &layout,
            Bounds::new(nsh_core::Point::default(), size),
        );
        text_a.insert_before(&surface.root, None);

        let field = NshView::new(41, ViewKind::Input);
        field.insert_before(&surface.root, None);
        crate::text_input::create(&surface, &field);
        crate::text_input::config(&surface, &field, &Default::default());
        crate::text_input::focus(&field);
        (surface, text_a, content.len_utf16())
    }

    #[test]
    fn shifted_shortcuts_still_fire_with_text_selected_around_an_editor() {
        std::thread::spawn(|| {
            use nsh_core::{
                EventKind,
                keymap::{KeyBinding, Keymap, Keystroke, When},
            };

            let (surface, view, _) = editor_with_selectable_text();
            select(surface.key(), &view, Some((0, 5)));
            for (vk, key) in [(0x41, "ctrl+shift+a"), (0x43, "ctrl+shift+c")] {
                let stroke = Keystroke::parse_with(key, false).unwrap();
                let binding = KeyBinding::new(1, stroke, When::Always, false);
                crate::keymap::set(&surface, Arc::new(Keymap::new(vec![binding])));
                let event = key_down(vk, true, true);
                assert!(crate::keymap::key(&surface, &event));
                assert!(
                    surface
                        .take_events()
                        .iter()
                        .any(|(_, kind, _)| *kind == EventKind::KeyCommand),
                    "{key}"
                );
                assert_eq!(view_selection(&view).unwrap().range.get(), Some((0, 5)));
            }
            crate::text_input::stopped(&surface);
        })
        .join()
        .expect("shifted shortcut selection thread panicked");
    }

    /// A focused field with nothing selected of its own (an Editor's
    /// keyboard sink) leaves Copy and Select All to the text selected
    /// around it, even when its bindings of Ctrl+C and Ctrl+A would fire
    /// (nsh#6663); a key its bindings edit by clears that selection first.
    #[test]
    fn copy_and_select_all_follow_the_selection_around_a_focused_editor() {
        std::thread::spawn(|| {
            use nsh_core::{
                EventKind,
                keymap::{KeyBinding, Keymap, Keystroke, When},
                platform::Os,
            };

            let (surface, text_a, full_len) = editor_with_selectable_text();

            // The editor's bindings: Ctrl+C, Ctrl+A and Shift+Left, all the
            // focus'.
            let binding = |id: u32, key: &str| {
                KeyBinding::new(
                    id,
                    Keystroke::parse(key, Os::Windows).unwrap(),
                    When::Always,
                    true,
                )
                .focus_keys(true)
            };
            crate::keymap::set(
                &surface,
                Arc::new(Keymap::new(vec![
                    binding(1, "ctrl+c"),
                    binding(2, "ctrl+a"),
                    binding(3, "shift+left"),
                ])),
            );
            let commands = |surface: &crate::surface::Surface| {
                surface
                    .take_events()
                    .into_iter()
                    .filter(|(_, kind, _)| *kind == EventKind::KeyCommand)
                    .count()
            };
            let range = || view_selection(&text_a).unwrap().range.get();

            // Nothing selected around the field: its bindings take the keys.
            assert!(crate::keymap::key(&surface, &key_down(0x43, true, false)));
            assert_eq!(commands(&surface), 1);

            // Text selected around it: Ctrl+C copies it, Ctrl+A selects all
            // of it, Ctrl+Insert copies it; no binding fires.
            select(surface.key(), &text_a, Some((0, 5)));
            surface.take_events();
            assert!(crate::keymap::key(&surface, &key_down(0x43, true, false)));
            assert_eq!(crate::system::clipboard_text().as_deref(), Some("Hello"));
            // Ctrl+Insert, which no binding takes, goes on to the selection.
            assert!(!crate::keymap::key(&surface, &key_down(0x2D, true, false)));
            assert!(crate::text_input::copies_around(
                &surface,
                surface.input_root().id()
            ));
            assert!(crate::keymap::key(&surface, &key_down(0x41, true, false)));
            assert_eq!(range(), Some((0, full_len)));
            assert_eq!(commands(&surface), 0);

            // A key the editor edits by: the selection around it goes, and
            // the binding fires.
            assert!(crate::keymap::key(&surface, &key_down(0x25, false, true)));
            assert_eq!(range(), None);
            assert_eq!(commands(&surface), 1);
            assert!(crate::keymap::key(&surface, &key_down(0x43, true, false)));
            assert_eq!(commands(&surface), 1);

            let field = crate::text_input::focused(&surface).expect("focused editor sink");
            let apply_selection = |selection: Option<(u32, u32)>, text_val: &str| {
                let mut props = field.state().props.clone();
                props.accessibility.value = Some(nsh_core::AccessibilityValue {
                    text: Some(text_val.into()),
                    text_selection: selection,
                    ..Default::default()
                });
                let old = std::mem::replace(&mut field.state_mut().props, props.clone());
                crate::text_input::props_changed(&surface, &field, &old, &props);
            };

            // Direction 1 (editor selected first, then outside text selected — nsh#6663):
            // keeping the editor's non-empty selection unchanged must NOT override
            // the newer surrounding text selection.
            apply_selection(Some((0, 6)), "Editor text");
            select(surface.key(), &text_a, Some((0, 5)));
            apply_selection(Some((0, 6)), "Editor text");
            surface.take_events();
            assert!(crate::keymap::key(&surface, &key_down(0x43, true, false)));
            assert_eq!(crate::system::clipboard_text().as_deref(), Some("Hello"));
            assert_eq!(commands(&surface), 0);
            assert_eq!(range(), Some((0, 5)));

            // Direction 2 (outside text selected first, then editor selection changes to a
            // new non-empty range): the newer editor selection clears the stale outside
            // selection so Ctrl+C fires the editor's focus binding.
            apply_selection(Some((7, 11)), "Editor text");
            assert_eq!(range(), None);
            assert!(!crate::text_input::copies_around(
                &surface,
                surface.input_root().id()
            ));
            surface.take_events();
            assert!(crate::keymap::key(&surface, &key_down(0x43, true, false)));
            assert_eq!(commands(&surface), 1);
            crate::text_input::stopped(&surface);
        })
        .join()
        .expect("editor copy selection thread panicked");
    }

    #[test]
    fn editor_selection_props_update_scopes_clearing_to_its_own_window() {
        std::thread::spawn(|| {
            use nsh_core::{
                EventKind, MountItem, ViewKind,
                keymap::{KeyBinding, Keymap, Keystroke, When},
                platform::Os,
            };

            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            surface.record_events();
            let _ = crate::app_window::tests::open_test_window(surface, 7, None);
            let _ = crate::app_window::tests::open_test_window(surface, 8, None);
            let win7 = crate::app_window::root_view(surface, 7).unwrap();
            let win8 = crate::app_window::root_view(surface, 8).unwrap();

            // Mount the editor input sink in secondary window 7 through Mounter.
            {
                let mut mounter = surface.mounter.borrow_mut();
                for item in [
                    MountItem::Create {
                        id: 41,
                        kind: ViewKind::Input,
                    },
                    MountItem::Insert {
                        parent: 7,
                        child: 41,
                        before: None,
                    },
                    MountItem::Input {
                        id: 41,
                        config: Default::default(),
                    },
                ] {
                    mounter.apply(surface, &item);
                }
            }
            let field = win7
                .with_children(|children| children.iter().find(|v| v.id() == 41).cloned())
                .expect("mounted input");
            crate::text_input::focus(&field);

            let engine = engine();
            let make_text = |id: u32, parent: &NshView| {
                let view = NshView::new(id, ViewKind::Text);
                view.state_mut().frame = crate::geom::rect(10.0, 10.0, 200.0, 40.0);
                let mut content = text(&[("Hello selectable world", plain(15.0))]);
                content.selectable = Some(true);
                let content = Arc::new(content);
                let (size, layout) = layout_of(&engine, &content, None);
                set(
                    &view,
                    &content,
                    &layout,
                    Bounds::new(nsh_core::Point::default(), size),
                );
                view.insert_before(parent, None);
                view
            };
            let text_7 = make_text(70, &win7);
            let text_8 = make_text(80, &win8);

            let binding = KeyBinding::new(
                1,
                Keystroke::parse("ctrl+c", Os::Windows).unwrap(),
                When::Always,
                true,
            )
            .focus_keys(true);
            crate::keymap::set(surface, Arc::new(Keymap::new(vec![binding])));
            let commands = || {
                surface
                    .take_events()
                    .into_iter()
                    .filter(|(_, kind, _)| *kind == EventKind::KeyCommand)
                    .count()
            };
            let apply_selection = |selection: Option<(u32, u32)>, text_val: &str| {
                let mut props = field.state().props.clone();
                props.accessibility.value = Some(nsh_core::AccessibilityValue {
                    text: Some(text_val.into()),
                    text_selection: selection,
                    ..Default::default()
                });
                surface
                    .mounter
                    .borrow_mut()
                    .apply(surface, &MountItem::ViewProps { id: 41, props });
            };

            // With input_root still at ROOT_ID (as during WM_NSH_WAKE):
            // 1. A selection in another window (window 8) must stay intact.
            select(surface.key(), &text_8, Some((0, 5)));
            apply_selection(Some((0, 6)), "Editor text");
            assert_eq!(view_selection(&text_8).unwrap().range.get(), Some((0, 5)));

            // 2. Selecting outside text in window 7 after the editor already had a
            //    selection keeps the outside selection across unchanged prop updates (nsh#6663).
            select(surface.key(), &text_7, Some((0, 5)));
            apply_selection(Some((0, 6)), "Editor text");
            assert_eq!(view_selection(&text_7).unwrap().range.get(), Some((0, 5)));
            {
                let _win7 = crate::app_window::enter(surface, 7);
                surface.take_events();
                assert!(crate::keymap::key(surface, &key_down(0x43, true, false)));
                assert_eq!(crate::system::clipboard_text().as_deref(), Some("Hello"));
                assert_eq!(commands(), 0);
            }

            // 3. Programmatic edits that shift text_selection along with a text change
            //    (e.g. inserting before the selection) must leave the outside selection intact.
            apply_selection(Some((2, 8)), "xxEditor text");
            assert_eq!(view_selection(&text_7).unwrap().range.get(), Some((0, 5)));
            {
                let _win7 = crate::app_window::enter(surface, 7);
                surface.take_events();
                assert!(crate::keymap::key(surface, &key_down(0x43, true, false)));
                assert_eq!(crate::system::clipboard_text().as_deref(), Some("Hello"));
                assert_eq!(commands(), 0);
            }

            // 4. Updating the editor selection to a new non-empty range with unchanged text
            //    via MountItem::ViewProps while input_root is ROOT_ID clears window 7's
            //    outside selection.
            assert_eq!(surface.input_root().id(), nsh_core::ROOT_ID);
            apply_selection(Some((9, 13)), "xxEditor text");
            assert_eq!(view_selection(&text_7).unwrap().range.get(), None);
            {
                let _win7 = crate::app_window::enter(surface, 7);
                surface.take_events();
                assert!(crate::keymap::key(surface, &key_down(0x43, true, false)));
                assert_eq!(commands(), 1);
            }
            crate::text_input::stopped(surface);
        })
        .join()
        .expect("secondary window editor selection thread panicked");
    }

    #[test]
    fn selection_keys_and_presses_stay_scoped_to_window_and_modal() {
        std::thread::spawn(|| {
            use nsh_core::{ModalAnimation, ModalConfig, ViewKind};

            let app = crate::app::AppView::new(None, Default::default()).unwrap();
            let surface = app.surface();
            let _ = crate::app_window::tests::open_test_window(surface, 7, None);
            let _ = crate::app_window::tests::open_test_window(surface, 8, None);
            let win7 = crate::app_window::root_view(surface, 7).unwrap();

            let engine = engine();
            let text_a = NshView::new(70, ViewKind::Text);
            text_a.state_mut().frame = crate::geom::rect(10.0, 10.0, 120.0, 40.0);
            let mut content = text(&[("Hello selectable world", plain(15.0))]);
            content.selectable = Some(true);
            let content = Arc::new(content);
            let (size, layout) = layout_of(&engine, &content, None);
            set(
                &text_a,
                &content,
                &layout,
                Bounds::new(nsh_core::Point::default(), size),
            );
            text_a.insert_before(&win7, None);

            let key_down = |vk: u16, ctrl: bool| crate::input::KeyEvent {
                vk,
                down: true,
                repeat: false,
                modifiers: crate::input::Modifiers {
                    ctrl,
                    ..Default::default()
                },
                scan: 0,
                extended: false,
                sys: false,
                translated: false,
                time: None,
            };
            let range = || view_selection(&text_a).unwrap().range.get();
            let full_len = content.len_utf16();

            select(surface.key(), &text_a, Some((0, 5)));
            assert_eq!(range(), Some((0, 5)));

            // 1. Keys in another app window must not see, copy, expand, or clear window 7's selection.
            {
                let _win8 = crate::app_window::enter(surface, 8);
                assert!(
                    !has_selection(surface),
                    "window 8 must not treat window 7's text selection as its own"
                );
                assert!(!key(surface, &key_down(0x1B, false))); // Escape
                assert!(!key(surface, &key_down(0x41, true))); // Ctrl+A
                assert!(!key(surface, &key_down(0x43, true))); // Ctrl+C
                assert_eq!(range(), Some((0, 5)));
            }

            // 2. Keys inside a modal over window 7 must not act on text behind the modal.
            let modal = NshView::new(71, ViewKind::Modal);
            modal.state_mut().frame = crate::geom::rect(0.0, 0.0, 400.0, 300.0);
            crate::navigation::modal_config(
                surface,
                &modal,
                &ModalConfig {
                    window: 7,
                    animation: ModalAnimation::None,
                    ..Default::default()
                },
            );
            crate::navigation::present(surface, &modal);
            {
                let _win7 = crate::app_window::enter(surface, 7);
                assert!(
                    !has_selection(surface),
                    "selection behind an open modal must not be active for keys"
                );
                assert!(!key(surface, &key_down(0x1B, false)));
                assert!(!key(surface, &key_down(0x41, true)));
                assert!(!key(surface, &key_down(0x43, true)));
                assert_eq!(range(), Some((0, 5)));

                // Pressing on the modal at coordinates overlapping the obscured text clears it.
                window_pressed(surface, 20.0, 20.0);
                assert_eq!(range(), None);

                // A selectable text inside the modal itself still works normally.
                let modal_text = NshView::new(72, ViewKind::Text);
                modal_text.state_mut().frame = crate::geom::rect(10.0, 10.0, 120.0, 40.0);
                set(
                    &modal_text,
                    &content,
                    &layout,
                    Bounds::new(nsh_core::Point::default(), size),
                );
                modal_text.insert_before(&modal, None);
                select(surface.key(), &modal_text, Some((0, 5)));
                assert!(has_selection(surface));
                window_pressed(surface, 20.0, 20.0);
                assert_eq!(view_selection(&modal_text).unwrap().range.get(), Some((0, 5)));
                assert!(key(surface, &key_down(0x1B, false)));
                assert_eq!(view_selection(&modal_text).unwrap().range.get(), None);
            }
            crate::navigation::dismiss(surface, &modal);

            // 3. Back in window 7 with no modal: inside press keeps it, overlapping press in window 8 clears it.
            select(surface.key(), &text_a, Some((0, 5)));
            {
                let _win7 = crate::app_window::enter(surface, 7);
                assert!(has_selection(surface));
                window_pressed(surface, 20.0, 20.0);
                assert_eq!(range(), Some((0, 5)));
            }
            {
                let _win8 = crate::app_window::enter(surface, 8);
                window_pressed(surface, 20.0, 20.0);
                assert_eq!(
                    range(),
                    None,
                    "pressing in window 8 at overlapping root coordinates must clear window 7's selection"
                );
            }

            // 4. In window 7, modified shortcuts pass through while Ctrl+A and plain Escape work.
            select(surface.key(), &text_a, Some((0, 5)));
            {
                let _win7 = crate::app_window::enter(surface, 7);
                let with_mods = |vk: u16, modifiers: crate::input::Modifiers| crate::input::KeyEvent {
                    vk,
                    down: true,
                    repeat: false,
                    modifiers,
                    scan: 0,
                    extended: false,
                    sys: false,
                    translated: false,
                    time: None,
                };
                let ctrl_shift = crate::input::Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                };
                let ctrl_alt = crate::input::Modifiers {
                    ctrl: true,
                    alt: true,
                    ..Default::default()
                };
                let ctrl_meta = crate::input::Modifiers {
                    ctrl: true,
                    meta: true,
                    ..Default::default()
                };
                let shift_only = crate::input::Modifiers {
                    shift: true,
                    ..Default::default()
                };
                assert!(!key(surface, &with_mods(0x41, ctrl_shift))); // Ctrl+Shift+A
                assert!(key(surface, &with_mods(0x43, ctrl_shift))); // Maka Keep-Local Ctrl+Shift+C copy
                assert!(!key(surface, &with_mods(0x2D, ctrl_shift))); // Ctrl+Shift+Insert
                assert!(!key(surface, &with_mods(0x41, ctrl_meta))); // Ctrl+Win+A
                assert!(!key(surface, &with_mods(0x43, ctrl_meta))); // Ctrl+Win+C
                assert!(!key(surface, &with_mods(0x43, ctrl_alt))); // Ctrl+Alt+C
                assert!(!key(surface, &with_mods(0x1B, shift_only))); // Shift+Escape
                assert!(!key(surface, &key_down(0x1B, true))); // Ctrl+Escape
                assert_eq!(range(), Some((0, 5)));

                assert!(key(surface, &key_down(0x41, true)));
                assert_eq!(range(), Some((0, full_len)));
                assert!(key(surface, &key_down(0x1B, false)));
                assert_eq!(range(), None);

                // 5. Through full input::key dispatch: with a focused field (empty selection)
                // and surrounding selected text, modified shortcuts pass through intact;
                // after blurring the field, modified Escape/Copy/Select All also pass through
                // while exact Ctrl+A and plain Escape still act.
                let field = NshView::new(73, ViewKind::Input);
                crate::text_input::create(surface, &field);
                field.insert_before(&win7, None);
                crate::text_input::focus(&field);
                crate::text_input::value(&field, "draft", 0);
                select(surface.key(), &text_a, Some((0, 5)));
                assert!(crate::text_input::copies_around(surface, 7));
                let ctrl_only = crate::input::Modifiers {
                    ctrl: true,
                    ..Default::default()
                };
                for (vk, mods) in [
                    (0x41, ctrl_shift),
                    (0x41, ctrl_meta),
                    (0x43, ctrl_meta),
                    (0x43, ctrl_alt),
                    (0x2D, ctrl_shift),
                    (0x2D, ctrl_meta),
                    (0x1B, ctrl_only),
                ] {
                    assert!(!crate::input::key(surface, with_mods(vk, mods)));
                    assert_eq!(range(), Some((0, 5)));
                }
                assert!(crate::input::key(surface, with_mods(0x43, ctrl_shift)));
                assert_eq!(range(), Some((0, 5)));
                crate::text_input::blur(&field);
                assert!(!crate::text_input::copies_around(surface, 7));
                for (vk, mods) in [
                    (0x41, ctrl_shift),
                    (0x41, ctrl_meta),
                    (0x43, ctrl_meta),
                    (0x43, ctrl_alt),
                    (0x2D, ctrl_shift),
                    (0x2D, ctrl_meta),
                    (0x1B, shift_only),
                    (0x1B, ctrl_only),
                ] {
                    assert!(!crate::input::key(surface, with_mods(vk, mods)));
                    assert_eq!(range(), Some((0, 5)));
                }
                assert!(crate::input::key(surface, with_mods(0x43, ctrl_shift)));
                assert_eq!(range(), Some((0, 5)));
                assert!(crate::input::key(surface, key_down(0x41, true)));
                assert_eq!(range(), Some((0, full_len)));
                assert!(crate::input::key(surface, key_down(0x1B, false)));
                assert_eq!(range(), None);
            }

            drop(app);
        })
        .join()
        .expect("isolated text selection scoping thread panicked");
    }

    #[test]
    fn emoji_prefers_the_first_color_family_in_the_stack() {
        let mut fonts = PresentationFonts::new(&crate::gfx::dwrite()).unwrap();
        let mut stack =
            PresentationStack::new(&fonts.system, None, "Segoe UI Symbol", None, 400, false);
        let cluster = ['⚽' as u16];
        assert_eq!(
            stack.select(&mut fonts, &cluster),
            Some((HSTRING::from("Segoe UI Emoji"), false))
        );

        // Give the same color face distinct names so the test needs only one installed emoji font.
        let font = find_matching_font(&fonts.system, "Segoe UI Emoji", 400, false).unwrap();
        let family = |name: &str, custom| PresentationFamily {
            name: HSTRING::from(name),
            custom,
            color: is_font_color(&font),
            font: font.clone(),
        };
        stack.0.push(family("First", true));
        stack.0.push(family("Second", false));
        assert_eq!(
            stack.select(&mut fonts, &cluster),
            Some((HSTRING::from("First"), true))
        );
        stack.0.swap(1, 2);
        assert_eq!(
            stack.select(&mut fonts, &cluster),
            Some((HSTRING::from("Second"), false))
        );
    }

    #[test]
    fn emoji_skips_color_families_missing_the_base_character() {
        let mut fonts = PresentationFonts::new(&crate::gfx::dwrite()).unwrap();
        let mut stack = PresentationStack::new(&fonts.system, None, "Arial", None, 400, false);
        let cluster: Vec<_> = "👩‍💻".encode_utf16().collect();

        // Use Arial's coverage to simulate a color font with a limited character set.
        assert!(!font_has_char(&stack.0[0].font, u32::from('👩')));
        stack.0[0].color = true;
        assert_eq!(
            stack.select(&mut fonts, &cluster),
            Some((HSTRING::from("Segoe UI Emoji"), false))
        );

        stack.0.push(PresentationFamily {
            name: HSTRING::from("Custom Emoji"),
            custom: true,
            font: find_matching_font(&fonts.system, "Segoe UI Emoji", 400, false).unwrap(),
            color: true,
        });
        assert_eq!(
            stack.select(&mut fonts, &cluster),
            Some((HSTRING::from("Custom Emoji"), true))
        );
    }

    #[test]
    fn emoji_cluster_utf16_stops_before_adjacent_text_and_emoji() {
        for (input, len, emoji) in [
            ("⚽A", 1, true),
            ("⚠\u{FE0E}", 2, false),
            ("⚠\u{FE0F}", 2, true),
            ("1", 1, false),
            ("1\u{FE0F}", 2, true),
            ("#\u{FE0F}", 2, true),
            ("*\u{FE0F}", 2, true),
            ("1\u{FE0F}\u{20E3}", 3, true),
            ("❤\u{FE0F}\u{200D}🔥", 5, true),
            ("🇨🇳🇯🇵", 4, true),
            ("☝🏽中", 3, true),
            ("😀\u{200D}A", 2, true),
        ] {
            let units: Vec<_> = input.encode_utf16().collect();
            assert_eq!(emoji_cluster_utf16(&units), (len, emoji), "{input:?}");
        }
    }

    #[test]
    fn emoji_scan_preserves_bases_across_block_boundaries() {
        assert_eq!(next_presentation(&[u16::from(b'a'); 64], 0), None);
        for cluster in ["1️⃣", "©️", "©︎", "😀", "⚽"] {
            for start in 63..=65 {
                let mut units = vec![u16::from(b'a'); start];
                units.extend(cluster.encode_utf16());
                let end = units.len();
                units.extend("中文".encode_utf16());
                assert_eq!(next_presentation(&units, 0), Some(start..end));
            }
        }
    }

    #[test]
    fn text_and_canvas_emoji_ranges_leave_surrounding_text_alone() {
        let engine = engine();
        let body = "Segoe UI Symbol";
        let emoji = "Segoe UI Emoji";
        let style = ResolvedTextStyle {
            font_family: Some(FontFamily::new(body)),
            ..plain(24.0)
        };
        let samples = [
            ("1#*", body),
            ("1\u{FE0F}#\u{FE0F}*\u{FE0F}", emoji),
            ("A中⚠︎", body),
            ("⚽", emoji),
            (" ", body),
            ("⚠️", emoji),
            ("\u{200D}B\u{200D}", body),
            ("1️⃣", emoji),
            (" ", body),
            ("#️⃣", emoji),
            ("⚠︎\u{200D}", body),
            ("❤️‍🔥", emoji),
            ("\u{200C}", body),
            ("1️⃣", emoji),
            ("\u{034F}", body),
            ("1️⃣⚽\u{FE00}❤️‍🔥", emoji),
            (" ", body),
            ("☝🏽", emoji),
            (" ", body),
            ("🇨🇳", emoji),
            ("文", body),
            (
                "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
                emoji,
            ),
            ("C", body),
        ];
        let sample: String = samples.iter().map(|(s, _)| *s).collect();
        let attributed = text(&[(&sample, style)]);
        let prepared = engine.prepare(&attributed);
        assert!(engine.ensure_dwrite(&prepared));
        let state = prepared.transient.dwrite.borrow();
        let text_layout = &state.as_ref().unwrap().layout;
        let units = prepared.laid();
        let format = engine.format(&attributed, false, true).unwrap();
        // SAFETY: the format and UTF-16 buffer are live for the call.
        let layout = unsafe {
            engine
                .factory
                .CreateTextLayout(units, &format, 500.0, 100.0)
        }
        .unwrap();
        apply_variation_selectors_for_family(&layout, units, Some(body), 400, false);

        for layout in [text_layout, &layout] {
            let mut at = 0;
            for (s, family) in samples {
                let mut name = [0; 64];
                let mut run = DWRITE_TEXT_RANGE::default();
                // SAFETY: the offset is in the layout and both outputs are writable.
                unsafe { layout.GetFontFamilyName(at, &mut name, Some(&mut run)) }.unwrap();
                let end = name.iter().position(|&u| u == 0).unwrap();
                assert_eq!(String::from_utf16_lossy(&name[..end]), family, "{s:?}");
                assert_eq!(run.startPosition, at, "{s:?}");
                // DirectWrite extends the final default format to the end of its index space.
                let len = run.length.min(units.len() as u32 - at);
                assert_eq!(len, s.encode_utf16().count() as u32, "{s:?}");
                at += len;
            }
        }
    }

    #[test]
    fn text_shapes_emoji_using_the_base_span() {
        let engine = engine();
        let symbol = ResolvedTextStyle {
            font_family: Some(FontFamily::new("Segoe UI Symbol")),
            ..plain(24.0)
        };
        let suffix = ResolvedTextStyle {
            font_family: Some(FontFamily::new("Segoe UI Emoji")),
            font_weight: 700,
            font_size: px(32.0),
            ..symbol
        };
        let spaced = ResolvedTextStyle {
            letter_spacing: px(3.0),
            ..symbol
        };
        for (left, right, style) in [
            ("⚽", "", symbol),
            ("🃏", "", symbol),
            ("1", "\u{FE0F}\u{20E3}", suffix),
            ("❤", "\u{FE0F}\u{200D}🔥", suffix),
            ("👩", "\u{200D}💻", suffix),
            ("☝", "🏽", spaced),
        ] {
            let t = text(&[(left, symbol), (right, style)]);
            let (_, layout) = layout_of(&engine, &t, None);
            let runs = &layout.downcast::<WinLayout>().unwrap().runs;
            assert_eq!(runs.len(), 1, "{left}{right}");
            assert_eq!(runs[0].glyphs.len(), 1, "{left}{right}");
            assert!(runs[0].layers.is_some(), "{left}{right}");
            assert_eq!(runs[0].font.size, symbol.font_size.0);
        }
    }

    #[test]
    fn variation_selector_fe0e_draws_monochrome_text() {
        let engine = engine();
        for s in [
            "☑\u{FE0E}",
            "❤\u{FE0E}",
            "☀\u{FE0E}",
            "⚠\u{FE0E}",
            "☺\u{FE0E}",
            "✔\u{FE0E}",
            "😀\u{FE0E}",
            "🫠\u{FE0E}",
        ] {
            let t = text(&[(s, plain(16.0))]);
            let (_, layout) = layout_of(&engine, &t, None);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert!(!l.runs.is_empty(), "{s:?} produced no runs");
            assert!(
                l.runs.iter().all(|r| r.layers.is_none()),
                "{s:?} should have no color layers under U+FE0E"
            );
        }

        // Mixed VS15 + VS16 in one string must keep each glyph in its own
        // presentation, including characters absent from Segoe UI Symbol that
        // stay in Segoe UI Emoji and rely on per-cluster layer stripping.
        for s in [
            "☑\u{FE0E}☑\u{FE0F}",
            "☑\u{FE0F}☑\u{FE0E}",
            "🫠\u{FE0E}😀",
            "😀🫠\u{FE0E}",
        ] {
            let t = text(&[(s, plain(16.0))]);
            let (_, layout) = layout_of(&engine, &t, None);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert!(
                l.runs.iter().any(|r| r.layers.is_none())
                    && l.runs.iter().any(|r| r.layers.is_some()),
                "{s:?} should produce both monochrome and color runs (got {} runs)",
                l.runs.len()
            );
        }

        // Pixel check: `☑\u{FE0E}` drawn in pure black on white must have dark
        // monochrome ink and zero chromatic (purple) pixels; `☑\u{FE0F}` must
        // render chromatic color emoji pixels.
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let Some(res) = resources(&gfx) else {
            return;
        };
        let brush = unsafe {
            gfx.dc
                .CreateSolidColorBrush(&crate::render::color_f(Color::BLACK), None)
        }
        .unwrap();
        let render_counts = |s: &str| -> (usize, usize) {
            let t = Arc::new(text(&[(s, plain(24.0))]));
            let (_, layout) = layout_of(&engine, &t, None);
            let l = layout.downcast::<WinLayout>().unwrap();
            let props = windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
                    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_TARGET,
                colorContext: std::mem::ManuallyDrop::new(None),
            };
            unsafe {
                let bmp = gfx
                    .dc
                    .CreateBitmap(
                        windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                            width: 48,
                            height: 48,
                        },
                        None,
                        0,
                        &props,
                    )
                    .unwrap();
                gfx.dc.SetTarget(&bmp);
                gfx.dc.SetDpi(96.0, 96.0);
                gfx.dc
                    .SetTextRenderingParams(rendering_params(HWND::default(), 1.0).as_ref());
                gfx.dc.BeginDraw();
                let transform = Matrix3x2::identity();
                gfx.dc.SetTransform(&transform);
                gfx.dc.Clear(Some(&crate::render::color_f(Color::rgba(
                    255, 255, 255, 255,
                ))));
                let painter = Painter {
                    fill: None,
                    dc: &gfx.dc,
                    brush: &brush,
                    res: &res,
                    transform,
                    scale: 1.0,
                    px: 1.0,
                };
                painter.paint(&t, l, 4.0, 4.0, None);
                gfx.dc.EndDraw(None, None).unwrap();
                gfx.dc.SetTarget(None);
                let read = gfx
                    .dc
                    .CreateBitmap(
                        windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                            width: 48,
                            height: 48,
                        },
                        None,
                        0,
                        &windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1 {
                            bitmapOptions:
                                windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ
                                    | windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                            ..props
                        },
                    )
                    .unwrap();
                read.CopyFromBitmap(None, &bmp, None).unwrap();
                let mapped = read
                    .Map(windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ)
                    .unwrap();
                let mut ink = 0usize;
                let mut chromatic = 0usize;
                for row in 0..48u32 {
                    let line = std::slice::from_raw_parts(
                        mapped.bits.add((row * mapped.pitch) as usize),
                        48 * 4,
                    );
                    for px in line.as_chunks::<4>().0 {
                        let (b, g, r) = (px[0], px[1], px[2]);
                        if r < 245 || g < 245 || b < 245 {
                            ink += 1;
                        }
                        if r.abs_diff(g) > 10 || g.abs_diff(b) > 10 || r.abs_diff(b) > 10 {
                            chromatic += 1;
                        }
                    }
                }
                read.Unmap().unwrap();
                (ink, chromatic)
            }
        };
        let (text_ink, text_chromatic) = render_counts("☑\u{FE0E}");
        assert!(
            text_ink > 20,
            "expected visible monochrome glyph for ☑\\uFE0E"
        );
        assert_eq!(
            text_chromatic, 0,
            "☑\\uFE0E drawn in black must have no chromatic pixels"
        );
        let (emoji_ink, emoji_chromatic) = render_counts("☑\u{FE0F}");
        assert!(emoji_ink > 20, "expected visible emoji glyph for ☑\\uFE0F");
        assert!(
            emoji_chromatic > 50,
            "☑\\uFE0F should render color emoji pixels"
        );
    }

    #[test]
    fn variation_selector_fe0f_selects_color_emoji_and_keeps_zwj_intact() {
        let engine = engine();
        for s in ["♥\u{FE0F}", "▶\u{FE0F}", "©\u{FE0F}", "1\u{FE0F}\u{20E3}"] {
            let t = text(&[(s, plain(16.0))]);
            let (_, layout) = layout_of(&engine, &t, None);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert!(
                l.runs.iter().any(|r| r.layers.is_some()),
                "{s:?} should render with color emoji layers under U+FE0F"
            );
        }
        // Non-emoji characters followed by U+FE0F must not switch to a color font.
        for s in ["a\u{FE0F}", "★\u{FE0F}", "1\u{FE0F}"] {
            let t = text(&[(s, plain(16.0))]);
            let (_, layout) = layout_of(&engine, &t, None);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert!(
                l.runs.iter().all(|r| r.layers.is_none()),
                "{s:?} has no color emoji glyph and must stay monochrome"
            );
        }
        // ZWJ sequences containing U+FE0F must remain a single color glyph run
        // without splitting at the variation selector boundary.
        for (s, single_glyph) in [
            ("🏳\u{FE0F}\u{200D}🌈", true),
            ("👩\u{200D}❤\u{FE0F}\u{200D}👨", false),
        ] {
            let t = text(&[(s, plain(16.0))]);
            let (_, layout) = layout_of(&engine, &t, None);
            let l = layout.downcast::<WinLayout>().unwrap();
            assert_eq!(l.runs.len(), 1, "{s:?} should stay in one run");
            if single_glyph {
                assert_eq!(
                    l.runs[0].glyphs.len(),
                    1,
                    "{s:?} should ligate into one glyph"
                );
            }
            assert!(
                l.runs[0].layers.is_some(),
                "{s:?} should have color emoji layers"
            );
        }

        // Mixed VS15 + emoji inside an RTL paragraph keeps valid non-overlapping
        // run geometry when Layer C splits a color-font run.
        let rtl_text = text(&[("\u{05D0} 🫠\u{FE0E}😀 \u{05D1}", plain(16.0))]);
        let (_, rtl_layout) = layout_of(&engine, &rtl_text, None);
        let rtl_l = rtl_layout.downcast::<WinLayout>().unwrap();
        assert!(
            rtl_l.runs.iter().any(|r| r.layers.is_none())
                && rtl_l.runs.iter().any(|r| r.layers.is_some()),
            "RTL mixed VS15/emoji should produce both monochrome and color runs"
        );
        assert!(
            rtl_l.runs.iter().all(|r| r.width() > 0.0),
            "all split runs should have positive advance width"
        );
    }

    #[test]
    fn variation_selector_draw_text_layout_honors_fe0e_and_fe0f() {
        let Ok(gfx) = crate::gfx::get() else {
            return;
        };
        let dwrite = crate::gfx::dwrite();
        let draw_counts = |s: &str| -> (usize, usize) {
            let units: Vec<u16> = s.encode_utf16().collect();
            unsafe {
                let fmt = dwrite
                    .CreateTextFormat(
                        &HSTRING::from(&*ui_family()),
                        None,
                        DWRITE_FONT_WEIGHT(400),
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        24.0,
                        &HSTRING::new(),
                    )
                    .unwrap();
                let layout = dwrite.CreateTextLayout(&units, &fmt, 100.0, 100.0).unwrap();
                apply_variation_selectors_for_family(&layout, &units, None, 400, false);
                let props = windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: windows::Win32::Graphics::Direct2D::Common::D2D1_PIXEL_FORMAT {
                        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode:
                            windows::Win32::Graphics::Direct2D::Common::D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_TARGET,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let bmp = gfx
                    .dc
                    .CreateBitmap(
                        windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                            width: 48,
                            height: 48,
                        },
                        None,
                        0,
                        &props,
                    )
                    .unwrap();
                let brush = gfx
                    .dc
                    .CreateSolidColorBrush(&crate::render::color_f(Color::BLACK), None)
                    .unwrap();
                gfx.dc.SetTarget(&bmp);
                gfx.dc.SetDpi(96.0, 96.0);
                gfx.dc
                    .SetTextRenderingParams(rendering_params(HWND::default(), 1.0).as_ref());
                gfx.dc.BeginDraw();
                gfx.dc.Clear(Some(&crate::render::color_f(Color::rgba(
                    255, 255, 255, 255,
                ))));
                gfx.dc.DrawTextLayout(
                    Vector2 { X: 4.0, Y: 4.0 },
                    &layout,
                    &brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
                gfx.dc.EndDraw(None, None).unwrap();
                gfx.dc.SetTarget(None);
                let read = gfx
                    .dc
                    .CreateBitmap(
                        windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U {
                            width: 48,
                            height: 48,
                        },
                        None,
                        0,
                        &windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES1 {
                            bitmapOptions:
                                windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ
                                    | windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                            ..props
                        },
                    )
                    .unwrap();
                read.CopyFromBitmap(None, &bmp, None).unwrap();
                let mapped = read
                    .Map(windows::Win32::Graphics::Direct2D::D2D1_MAP_OPTIONS_READ)
                    .unwrap();
                let mut ink = 0usize;
                let mut chromatic = 0usize;
                for row in 0..48u32 {
                    let line = std::slice::from_raw_parts(
                        mapped.bits.add((row * mapped.pitch) as usize),
                        48 * 4,
                    );
                    for px in line.as_chunks::<4>().0 {
                        let (b, g, r) = (px[0], px[1], px[2]);
                        if r < 245 || g < 245 || b < 245 {
                            ink += 1;
                        }
                        if r.abs_diff(g) > 10 || g.abs_diff(b) > 10 || r.abs_diff(b) > 10 {
                            chromatic += 1;
                        }
                    }
                }
                read.Unmap().unwrap();
                (ink, chromatic)
            }
        };
        let (ink, chromatic) = draw_counts("☑\u{FE0E}");
        assert!(
            ink > 20 && chromatic == 0,
            "☑\\uFE0E: ink={ink}, chromatic={chromatic}"
        );
        let (ink, chromatic) = draw_counts("♥\u{FE0F}");
        assert!(
            ink > 20 && chromatic > 50,
            "♥\\uFE0F: ink={ink}, chromatic={chromatic}"
        );
    }

    #[test]
    fn selection_delta_computes_exact_symmetric_difference() {
        assert_eq!(selection_delta(None, None), [None, None]);
        assert_eq!(selection_delta(Some((5, 5)), Some((5, 5))), [None, None]);
        assert_eq!(selection_delta(None, Some((2, 8))), [Some((2, 8)), None]);
        assert_eq!(selection_delta(Some((2, 8)), None), [Some((2, 8)), None]);
        // Extending forward from anchor 2.
        assert_eq!(
            selection_delta(Some((2, 8)), Some((2, 14))),
            [None, Some((8, 14))]
        );
        // Contracting back toward anchor 2.
        assert_eq!(
            selection_delta(Some((2, 14)), Some((2, 8))),
            [None, Some((8, 14))]
        );
        // Extending backward from anchor 10.
        assert_eq!(
            selection_delta(Some((6, 10)), Some((1, 10))),
            [Some((1, 6)), None]
        );
        // Flipping across anchor 10 (6..10 -> 10..15).
        assert_eq!(
            selection_delta(Some((6, 10)), Some((10, 15))),
            [Some((6, 10)), Some((10, 15))]
        );
        // Disjoint jump (2..5 -> 20..25).
        assert_eq!(
            selection_delta(Some((2, 5)), Some((20, 25))),
            [Some((2, 5)), Some((20, 25))]
        );
    }

    #[test]
    fn range_rects_stop_range_matches_full_scan_on_edge_cases() {
        let engine = engine();
        let brute_force = |l: &WinLayout, (a, b): (u32, u32)| -> Vec<(u32, u32, u32, u32)> {
            let mut out = Vec::new();
            let mut spans: Vec<(f32, f32)> = Vec::new();
            for line in &l.lines {
                let (y, h) = (line.info.y.0, line.info.height.0);
                spans.clear();
                for s in l.line_stops(line) {
                    if !s.sign && s.index >= a && s.index < b {
                        spans.push((s.x, s.x + s.width));
                    }
                }
                spans.sort_by(|p, q| p.0.total_cmp(&q.0));
                let mut current: Option<(f32, f32)> = None;
                for &(x0, x1) in &spans {
                    current = match current {
                        Some((c0, c1)) if x0 <= c1 + 0.5 => Some((c0, c1.max(x1))),
                        Some((c0, c1)) => {
                            out.push((c0.to_bits(), y.to_bits(), (c1 - c0).to_bits(), h.to_bits()));
                            Some((x0, x1))
                        }
                        None => Some((x0, x1)),
                    };
                }
                if let Some((c0, c1)) = current {
                    out.push((c0.to_bits(), y.to_bits(), (c1 - c0).to_bits(), h.to_bits()));
                }
            }
            out
        };

        let check = |name: &str, t: &AttributedText, width: Option<f32>, indent: Option<Points>| {
            let mut options = nsh_core::TextOptions::default();
            options.indent = indent;
            let prepared =
                engine.prepare_with(t, &nsh_core::AttachmentAlignments::default(), &options);
            let size = engine.measure(&prepared, width.map(px));
            let layout = engine.layout(&prepared, size);
            let l = layout.downcast::<WinLayout>().unwrap();
            let len = t.text.encode_utf16().count() as u32;
            let probes = [
                (0, 0),
                (0, 1),
                (0, len),
                (0, len + 5),
                (len / 4, len / 2),
                (len / 3, len),
                (len.saturating_sub(3), len),
                (len.saturating_sub(1), len + 2),
                (len, len + 2),
            ];
            for r in probes {
                let mut fast = Vec::new();
                l.range_rects(r, |x, y, w, h| {
                    fast.push((x.to_bits(), y.to_bits(), w.to_bits(), h.to_bits()));
                });
                assert_eq!(fast, brute_force(l, r), "{name} range={r:?}");
            }
        };

        // Multi-line Latin + CJK + mixed RTL bidi.
        let bidi = text(&[(
            "Alpha beta gamma\nשלום עולם hello مرحبا 123\n中文测试文本换行排版验证\nFinal line here",
            plain(14.0),
        )]);
        check("bidi_multiline", &bidi, Some(140.0), None);
        check("bidi_indented", &bidi, Some(140.0), Some(Points(24.0)));

        // Paragraph cut (tail ellipsis on multi-paragraph max_lines).
        let mut pcut = text(&[(
            "First paragraph\nSecond paragraph\nThird paragraph",
            plain(14.0),
        )]);
        pcut.max_lines = 2;
        pcut.ellipsize = EllipsizeMode::Tail;
        check("paragraph_cut", &pcut, Some(220.0), None);

        // Head & middle single-line and multi-line cuts.
        for mode in [EllipsizeMode::Head, EllipsizeMode::Middle] {
            let mut cut = text(&[(
                "A very long single line of text that must be trimmed with an ellipsis",
                plain(14.0),
            )]);
            cut.max_lines = 1;
            cut.ellipsize = mode;
            check(
                &format!("cut_{mode:?}"),
                &cut,
                Some(120.0),
                Some(Points(12.0)),
            );

            let mut multiline = cut.clone();
            multiline.max_lines = 2;
            check(
                &format!("cut_multiline_{mode:?}"),
                &multiline,
                Some(120.0),
                Some(Points(12.0)),
            );

            let mut multipara =
                text(&[("First\nSecond paragraph content\nThird end", plain(14.0))]);
            multipara.max_lines = 2;
            multipara.ellipsize = mode;
            check(
                &format!("cut_multipara_wide_{mode:?}"),
                &multipara,
                Some(400.0),
                Some(Points(12.0)),
            );
            check(
                &format!("cut_multipara_narrow_{mode:?}"),
                &multipara,
                Some(90.0),
                Some(Points(12.0)),
            );
        }

        // Inline attachments.
        let mut attached = text(&[("Before \u{FFFC} middle \u{FFFC} after", plain(14.0))]);
        attached.attachments.push(nsh_core::TextAttachment {
            index: 7,
            width: Points(18.0),
            height: Points(18.0),
        });
        attached.attachments.push(nsh_core::TextAttachment {
            index: 16,
            width: Points(18.0),
            height: Points(18.0),
        });
        check("attachments", &attached, Some(110.0), None);
    }
}
