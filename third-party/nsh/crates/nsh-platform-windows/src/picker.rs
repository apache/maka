//! `Picker.pickImages`: the shell's file open dialog (`IFileOpenDialog`),
//! owned by the surface's window and filtered to the image formats NSH takes.
//! It runs on a thread of its own (a single-threaded COM apartment), so the
//! surface's message loop never waits in it. The picked files are read and
//! prepared as the request says ([`nsh_core::picker::prepare_image`]: WIC
//! applies EXIF orientation, scales down to `max_dimension`, encodes PNG as
//! PNG and other formats as JPEG of `quality`, preserves RGB ICC color
//! profiles, and falls back to the `image` crate for GIF and WebP when no WIC
//! codec is installed) and go to the engine in one root `Pick` event.

use std::{io::Cursor, path::PathBuf, rc::Rc};

use image::{ImageDecoder, metadata::Orientation};
use nsh_core::{
    EventKind, EventPayload, ImageData, ROOT_ID,
    geometry::{DevicePixels, Percentage, Size},
    picker::{PickRequest, PickedFile, PickedSource},
};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_ContainerFormatBmp, GUID_ContainerFormatGif,
            GUID_ContainerFormatIco, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
            GUID_ContainerFormatTiff, GUID_ContainerFormatWebp, GUID_ContainerFormatWmp,
            GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA,
            GUID_WICPixelFormat32bppCMYK, GUID_WICPixelFormat32bppPBGRA,
            GUID_WICPixelFormat40bppCMYKAlpha, GUID_WICPixelFormat64bppCMYK,
            GUID_WICPixelFormat80bppCMYKAlpha, IWICBitmapFrameDecode, IWICBitmapSource,
            IWICColorContext, IWICImagingFactory, WICBitmapCacheOnLoad, WICBitmapEncoderNoCache,
            WICBitmapInterpolationModeFant, WICColorContextProfile, WICConvertBitmapSource,
            WICDecodeMetadataCacheOnDemand,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STREAM_SEEK_END,
                STREAM_SEEK_SET,
                StructuredStorage::{IPropertyBag2, PROPBAG2},
            },
            Variant::{VARIANT, VT_R4},
        },
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
            FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SHCreateMemStream,
            SIGDN_FILESYSPATH,
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR, PWSTR},
};

use crate::surface::Surface;

/// The extensions the dialog offers.
const EXTENSIONS: [&str; 12] = [
    "jpg", "jpeg", "jpe", "png", "gif", "webp", "heic", "heif", "avif", "tif", "tiff", "bmp",
];

/// Shows the dialog for pick `id`.
pub(crate) fn pick_images(surface: &Rc<Surface>, id: u32, request: PickRequest) {
    let mut control = None;
    surface.control(|c| control = Some(c.clone()));
    let Some(control) = control else { return };
    // A window handle is an address the other thread only hands to the
    // dialog as its owner (null when no window of the surface is visible).
    let owner = crate::presenting::window_for(surface).map_or(0, |h| h.0 as isize);
    let spawned = std::thread::Builder::new()
        .name("nsh-picker".into())
        .spawn(move || {
            let _cover = crate::headless::cover_thread();
            let paths = open(HWND(owner as *mut _), &request).unwrap_or_else(|e| {
                log::warn!("the file dialog failed: {e}");
                Vec::new()
            });
            let files = prepare_files(&paths, &request);
            control.dispatch_event(ROOT_ID, EventKind::Pick, EventPayload::Picked { id, files });
        });
    if let Err(e) = spawned {
        log::warn!("cannot show the file dialog: {e}");
    }
}

/// The paths picked in the dialog; none when it was cancelled.
fn open(owner: HWND, request: &PickRequest) -> windows::core::Result<Vec<PathBuf>> {
    // SAFETY: COM initialized for this thread, which owns the dialog until
    // it returns; the filter strings outlive the call that reads them.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let mut options = dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM;
            if request.multiple() {
                options |= FOS_ALLOWMULTISELECT;
            }
            dialog.SetOptions(options)?;
            // No label of NSH's own: the filter shows its patterns.
            let pattern = EXTENSIONS
                .iter()
                .map(|e| format!("*.{e}"))
                .collect::<Vec<_>>()
                .join(";");
            let pattern = HSTRING::from(pattern);
            let spec = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(pattern.as_ptr()),
                pszSpec: PCWSTR(pattern.as_ptr()),
            }];
            dialog.SetFileTypes(&spec)?;
            let owner = (!owner.is_invalid()).then_some(owner);
            if dialog.Show(owner).is_err() {
                // Cancelled.
                return Ok(Vec::new());
            }
            let items = dialog.GetResults()?;
            let mut paths = Vec::new();
            for i in 0..items.GetCount()? {
                let item = items.GetItemAt(i)?;
                let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
                if let Ok(text) = path.to_string() {
                    paths.push(PathBuf::from(text));
                }
                CoTaskMemFree(Some(path.0 as *const _));
            }
            Ok(paths)
        })();
        CoUninitialize();
        result
    }
}

/// Runs `f` with a thread-local-free WIC imaging factory under a balanced COM
/// MTA initialization. Every WIC object created in `f` drops before
/// `CoUninitialize`.
fn with_wic<T>(f: impl FnOnce(Option<&IWICImagingFactory>) -> T) -> T {
    // SAFETY: initializes COM on this thread when needed; balanced below only
    // if this call succeeded (`S_OK` or `S_FALSE`), after `wic` and all objects
    // derived from it drop.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let result = {
        let wic: Option<IWICImagingFactory> =
            unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }.ok();
        f(wic.as_ref())
    };
    if com {
        // SAFETY: every COM object created inside `result`'s block has dropped.
        unsafe { CoUninitialize() };
    }
    result
}

/// Reads and prepares the picked image files at `paths`, in order, up to
/// `request.limit`. Files that cannot be read or prepared are logged and
/// skipped.
fn prepare_files(paths: &[PathBuf], request: &PickRequest) -> Vec<PickedFile> {
    if paths.is_empty() {
        return Vec::new();
    }
    with_wic(|wic| {
        paths
            .iter()
            .take(request.limit.max(1) as usize)
            .filter_map(|path| {
                let bytes = std::fs::read(path)
                    .inspect_err(|e| log::warn!("cannot read the picked {}: {e}", path.display()))
                    .ok()?;
                let name = path.file_name()?.to_string_lossy().into_owned();
                let Some(mut file) = prepare_with_wic(wic, bytes, &name, request) else {
                    log::warn!("cannot prepare the picked {}", path.display());
                    return None;
                };
                file.last_modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
                Some(file)
            })
            .collect()
    })
}

/// Prepares `bytes`, an image file named `name`, as `request` says using
/// `wic` when available.
fn prepare_with_wic(
    wic: Option<&IWICImagingFactory>,
    bytes: Vec<u8>,
    name: &str,
    request: &PickRequest,
) -> Option<PickedFile> {
    let source = Picked::new(wic, bytes, name)?;
    nsh_core::picker::prepare_image(source, name, request)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decoder {
    Wic,
    ImageCrate,
    HeaderOnly,
}

/// A picked image whose metadata has been probed without retaining any
/// self-referential COM stream pointing into `bytes`.
struct Picked<'a> {
    wic: Option<&'a IWICImagingFactory>,
    bytes: Vec<u8>,
    mime: &'static str,
    size: Size<DevicePixels>,
    decoder: Decoder,
}

impl<'a> Picked<'a> {
    fn new(wic: Option<&'a IWICImagingFactory>, bytes: Vec<u8>, name: &str) -> Option<Self> {
        if bytes.is_empty() {
            return None;
        }
        // GIF logical screen dimensions come from the container header, whereas
        // WIC frame 0 reports only the first frame's sub-rectangle.
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            let (mime, size) = probe_image_crate(&bytes, name)?;
            return Some(Self {
                wic,
                bytes,
                mime,
                size,
                decoder: Decoder::ImageCrate,
            });
        }
        if let Some(wic) = wic
            && let Some((mime, size)) = probe_wic(wic, &bytes, name)
        {
            return Some(Self {
                wic: Some(wic),
                bytes,
                mime,
                size,
                decoder: Decoder::Wic,
            });
        }
        if let Some((mime, size)) = probe_image_crate(&bytes, name) {
            return Some(Self {
                wic,
                bytes,
                mime,
                size,
                decoder: Decoder::ImageCrate,
            });
        }
        // Header-only fallback for formats whose optional Windows codec is not
        // installed (e.g. HEIC/HEIF/AVIF): `Current` keeps the original file,
        // while `Compatible` or scaling refuses to leak an unencoded file.
        if let Some(mime) = nsh_core::picker::sniff(&bytes)
            && let Some(size) = nsh_core::picker::image_size(&bytes)
            && size.width.0 > 0
            && size.height.0 > 0
        {
            return Some(Self {
                wic,
                bytes,
                mime,
                size,
                decoder: Decoder::HeaderOnly,
            });
        }
        None
    }
}

impl PickedSource for Picked<'_> {
    fn mime(&self) -> &str {
        self.mime
    }

    fn size(&self) -> Size<DevicePixels> {
        self.size
    }

    fn into_bytes(self) -> Option<ImageData> {
        Some(ImageData::new(self.bytes))
    }

    fn encode(
        self,
        png: bool,
        target: Size<DevicePixels>,
        quality: Percentage,
    ) -> Option<(Vec<u8>, Size<DevicePixels>)> {
        let target_w = u32::try_from(target.width.0).ok().filter(|&v| v > 0)?;
        let target_h = u32::try_from(target.height.0).ok().filter(|&v| v > 0)?;
        let wic = self.wic?;
        match self.decoder {
            Decoder::Wic => encode_wic(wic, &self.bytes, (target_w, target_h), png, quality),
            Decoder::ImageCrate => {
                encode_image_crate(wic, &self.bytes, (target_w, target_h), png, quality)
            }
            Decoder::HeaderOnly => {
                log::warn!(
                    "cannot convert picked {} image: no Windows codec available",
                    self.mime
                );
                None
            }
        }
    }
}

/// Probes `bytes` via WIC and returns its MIME type and EXIF-oriented pixel
/// size. All COM objects drop before returning.
fn probe_wic(
    wic: &IWICImagingFactory,
    bytes: &[u8],
    name: &str,
) -> Option<(&'static str, Size<DevicePixels>)> {
    // SAFETY: COM is initialized on this thread; `bytes` outlives the WIC
    // stream, decoder and frame, which all drop before this function returns.
    unsafe {
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let container = decoder.GetContainerFormat().ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut raw_w, mut raw_h) = (0, 0);
        frame.GetSize(&mut raw_w, &mut raw_h).ok()?;
        if raw_w == 0 || raw_h == 0 {
            return None;
        }
        let orientation = crate::image::exif_orientation(&frame);
        let (w, h) = if crate::image::exif_swaps_axes(orientation) {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };
        let size = Size::new(
            DevicePixels(i32::try_from(w).ok()?),
            DevicePixels(i32::try_from(h).ok()?),
        );
        let mime = mime_for_container(&container, bytes, name);
        Some((mime, size))
    }
}

/// Maps a WIC container format GUID to its media type. `HEIF` covers both HEIC
/// and AVIF, so those defer to header sniffing first.
fn mime_for_container(container: &GUID, bytes: &[u8], name: &str) -> &'static str {
    if *container == GUID_ContainerFormatJpeg {
        "image/jpeg"
    } else if *container == GUID_ContainerFormatPng {
        "image/png"
    } else if *container == GUID_ContainerFormatGif {
        "image/gif"
    } else if *container == GUID_ContainerFormatBmp {
        "image/bmp"
    } else if *container == GUID_ContainerFormatTiff {
        "image/tiff"
    } else if *container == GUID_ContainerFormatWebp {
        "image/webp"
    } else if *container == GUID_ContainerFormatWmp {
        "image/vnd.ms-photo"
    } else if *container == GUID_ContainerFormatIco {
        "image/x-icon"
    } else {
        nsh_core::picker::sniff(bytes)
            .or_else(|| nsh_core::picker::mime_for_name(name))
            .unwrap_or("application/octet-stream")
    }
}

/// Probes `bytes` using the `image` crate (for formats such as WebP when no
/// system WIC codec is installed).
fn probe_image_crate(bytes: &[u8], name: &str) -> Option<(&'static str, Size<DevicePixels>)> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let (raw_w, raw_h) = decoder.dimensions();
    if raw_w == 0 || raw_h == 0 {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let swaps = matches!(
        orientation,
        Some(
            Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Rotate90FlipH
                | Orientation::Rotate270FlipH
        )
    );
    let (w, h) = if swaps {
        (raw_h, raw_w)
    } else {
        (raw_w, raw_h)
    };
    let size = Size::new(
        DevicePixels(i32::try_from(w).ok()?),
        DevicePixels(i32::try_from(h).ok()?),
    );
    let mime = nsh_core::picker::sniff(bytes)
        .or_else(|| nsh_core::picker::mime_for_name(name))
        .unwrap_or("application/octet-stream");
    Some((mime, size))
}

/// Decodes, scales (in raw axes before rotating), applies EXIF orientation and
/// encodes `bytes` via WIC.
fn encode_wic(
    wic: &IWICImagingFactory,
    bytes: &[u8],
    (target_w, target_h): (u32, u32),
    png: bool,
    quality: Percentage,
) -> Option<(Vec<u8>, Size<DevicePixels>)> {
    // SAFETY: COM is initialized on this thread; `bytes` outlives the WIC
    // stream and decoder, and all COM objects drop before returning.
    unsafe {
        let stream = wic.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut raw_w, mut raw_h) = (0, 0);
        frame.GetSize(&mut raw_w, &mut raw_h).ok()?;
        if raw_w == 0 || raw_h == 0 {
            return None;
        }
        let orientation = crate::image::exif_orientation(&frame);
        let swaps = crate::image::exif_swaps_axes(orientation);
        let (raw_tw, raw_th) = if swaps {
            (target_h, target_w)
        } else {
            (target_w, target_h)
        };
        let needs_scale = (raw_tw, raw_th) != (raw_w, raw_h);
        let pixel_format = frame.GetPixelFormat().ok();
        let opaque = pixel_format
            .as_ref()
            .is_some_and(crate::image::is_opaque_wic_format);
        let color_contexts = rgb_color_contexts(wic, &frame, pixel_format.as_ref());

        // Scale in the raw frame's axes before the flip-rotator so 90°/270°
        // rotations transpose only the scaled pixels. Opaque formats scale
        // directly (allowing native DCT downscaling in JPEG codecs), while
        // alpha and indexed formats convert to premultiplied 32bppPBGRA first
        // so transparent edges do not darken.
        let mut source: IWICBitmapSource = if needs_scale {
            if opaque {
                let scaler = wic.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(&frame, raw_tw, raw_th, WICBitmapInterpolationModeFant)
                    .ok()?;
                scaler.cast().ok()?
            } else {
                let converted =
                    WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &frame).ok()?;
                let scaler = wic.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(&converted, raw_tw, raw_th, WICBitmapInterpolationModeFant)
                    .ok()?;
                scaler.cast().ok()?
            }
        } else {
            frame.cast().ok()?
        };
        if let Some(transform) = crate::image::exif_transform(orientation) {
            // Materialize the source sequentially into memory before rotating:
            // some decoders (such as CMYK JPEG and 16-bit LZW TIFF) re-decode
            // entire scanline strips for every transposed column otherwise.
            let cached = wic
                .CreateBitmapFromSource(&source, WICBitmapCacheOnLoad)
                .ok()?;
            let rotator = wic.CreateBitmapFlipRotator().ok()?;
            rotator.Initialize(&cached, transform).ok()?;
            source = rotator.cast().ok()?;
        }
        let (mut out_w, mut out_h) = (0, 0);
        source.GetSize(&mut out_w, &mut out_h).ok()?;
        if out_w == 0 || out_h == 0 {
            return None;
        }
        encode_wic_source(
            wic,
            &source,
            out_w,
            out_h,
            opaque,
            png,
            quality,
            &color_contexts,
        )
    }
}

/// Whether `format` is a CMYK WIC pixel format whose color contexts must not be
/// copied onto RGB output.
fn is_cmyk_wic_format(format: &GUID) -> bool {
    [
        GUID_WICPixelFormat32bppCMYK,
        GUID_WICPixelFormat40bppCMYKAlpha,
        GUID_WICPixelFormat64bppCMYK,
        GUID_WICPixelFormat80bppCMYKAlpha,
    ]
    .contains(format)
}

/// Whether `bytes` begins with an ICC profile header identifying an RGB color
/// space (`b"RGB "` at offset 16 and signature `b"acsp"` at offset 36).
fn is_rgb_icc_profile(bytes: &[u8]) -> bool {
    bytes.len() >= 40 && &bytes[16..20] == b"RGB " && &bytes[36..40] == b"acsp"
}

/// Reads all color contexts attached to `frame`.
///
/// # Safety
/// COM must be initialized on the calling thread and `wic`/`frame` must be live
/// COM objects.
unsafe fn frame_color_contexts(
    wic: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
) -> Vec<Option<IWICColorContext>> {
    unsafe {
        let mut count = 0u32;
        // Pass null when querying the count: `&mut []` produces a non-null
        // dangling pointer that WIC rejects with E_INVALIDARG.
        let hr = (Interface::vtable(frame).GetColorContexts)(
            frame.as_raw(),
            0,
            std::ptr::null_mut(),
            &mut count,
        );
        if hr.is_err() || count == 0 {
            return Vec::new();
        }
        let mut contexts = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let Ok(ctx) = wic.CreateColorContext() else {
                return Vec::new();
            };
            contexts.push(Some(ctx));
        }
        let mut actual = 0u32;
        if frame.GetColorContexts(&mut contexts, &mut actual).is_err() {
            return Vec::new();
        }
        contexts.truncate(actual as usize);
        contexts
    }
}

/// Returns the raw ICC profile bytes of `ctx` when it holds an ICC profile.
///
/// # Safety
/// COM must be initialized on the calling thread and `ctx` must be live.
unsafe fn color_context_profile_bytes(ctx: &IWICColorContext) -> Option<Vec<u8>> {
    unsafe {
        if ctx.GetType().ok()? != WICColorContextProfile {
            return None;
        }
        let mut len = 0u32;
        // Pass null when querying the byte length for the same reason as
        // `frame_color_contexts`.
        let hr = (Interface::vtable(ctx).GetProfileBytes)(
            ctx.as_raw(),
            0,
            std::ptr::null_mut(),
            &mut len,
        );
        if hr.is_err() || len == 0 {
            return None;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len as usize).ok()?;
        bytes.resize(len as usize, 0);
        let mut read = 0u32;
        ctx.GetProfileBytes(&mut bytes, &mut read).ok()?;
        bytes.truncate(read as usize);
        Some(bytes)
    }
}

/// Returns the RGB ICC color contexts from `frame`, skipping CMYK sources and
/// non-RGB profiles so they are never attached to RGB output.
///
/// # Safety
/// COM must be initialized on the calling thread and `wic`/`frame` must be live
/// COM objects.
unsafe fn rgb_color_contexts(
    wic: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    pixel_format: Option<&GUID>,
) -> Vec<Option<IWICColorContext>> {
    if pixel_format.is_some_and(is_cmyk_wic_format) {
        return Vec::new();
    }
    unsafe {
        frame_color_contexts(wic, frame)
            .into_iter()
            .filter(|entry| {
                entry
                    .as_ref()
                    .and_then(|ctx| color_context_profile_bytes(ctx))
                    .is_some_and(|bytes| is_rgb_icc_profile(&bytes))
            })
            .collect()
    }
}

/// Builds a WIC color context from raw ICC bytes when they describe an RGB
/// color space.
///
/// # Safety
/// COM must be initialized on the calling thread and `wic` must be live.
unsafe fn color_context_from_icc(wic: &IWICImagingFactory, icc: &[u8]) -> Option<IWICColorContext> {
    if !is_rgb_icc_profile(icc) {
        return None;
    }
    unsafe {
        let ctx = wic.CreateColorContext().ok()?;
        ctx.InitializeFromMemory(icc).ok()?;
        Some(ctx)
    }
}

/// Decodes `bytes` with the `image` crate (applying orientation and rendering
/// GIF frame 0 onto its full logical canvas), scales with WIC if needed and
/// encodes via WIC.
fn encode_image_crate(
    wic: &IWICImagingFactory,
    bytes: &[u8],
    (target_w, target_h): (u32, u32),
    png: bool,
    quality: Percentage,
) -> Option<(Vec<u8>, Size<DevicePixels>)> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok();
    let icc = decoder.icc_profile().ok().flatten();
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        decoded.apply_orientation(orientation);
    }
    let mut rgba = decoded.into_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let stride = w.checked_mul(4)?;
    // Convert straight RGBA to premultiplied 32bppPBGRA before scaling so
    // transparent edges do not darken.
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        let (r, g, b) = (px[0], px[1], px[2]);
        if a < 255 {
            px[0] = ((u32::from(b) * a + 127) / 255) as u8;
            px[1] = ((u32::from(g) * a + 127) / 255) as u8;
            px[2] = ((u32::from(r) * a + 127) / 255) as u8;
        } else {
            px[0] = b;
            px[2] = r;
        }
    }
    // SAFETY: COM is initialized on this thread; `rgba` outlives `bitmap` and
    // any scaler reading from it, and `encode_wic_source` consumes all pixels
    // before returning.
    unsafe {
        let bitmap = wic
            .CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, stride, rgba.as_raw())
            .ok()?;
        let source: IWICBitmapSource = if (w, h) != (target_w, target_h) {
            let scaler = wic.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&bitmap, target_w, target_h, WICBitmapInterpolationModeFant)
                .ok()?;
            scaler.cast().ok()?
        } else {
            bitmap.cast().ok()?
        };
        let (mut out_w, mut out_h) = (0, 0);
        source.GetSize(&mut out_w, &mut out_h).ok()?;
        if out_w == 0 || out_h == 0 {
            return None;
        }
        let color_contexts: Vec<Option<IWICColorContext>> = icc
            .as_deref()
            .and_then(|bytes| color_context_from_icc(wic, bytes))
            .into_iter()
            .map(Some)
            .collect();
        encode_wic_source(
            wic,
            &source,
            out_w,
            out_h,
            false,
            png,
            quality,
            &color_contexts,
        )
    }
}

/// Encodes `source` (`width` × `height`) as a PNG (straight `32bppBGRA`) or
/// JPEG (`24bppBGR` with `ImageQuality`, compositing alpha over white when
/// `!opaque`), preserving any RGB ICC `color_contexts`.
#[allow(clippy::too_many_arguments)]
fn encode_wic_source(
    wic: &IWICImagingFactory,
    source: &IWICBitmapSource,
    width: u32,
    height: u32,
    opaque: bool,
    png: bool,
    quality: Percentage,
    color_contexts: &[Option<IWICColorContext>],
) -> Option<(Vec<u8>, Size<DevicePixels>)> {
    let out_size = Size::new(
        DevicePixels(i32::try_from(width).ok()?),
        DevicePixels(i32::try_from(height).ok()?),
    );
    // SAFETY: COM is initialized on this thread; pixel buffers are sized with
    // checked arithmetic to hold all `height` rows, and every COM object drops
    // before returning.
    unsafe {
        let stream = SHCreateMemStream(None)?;
        if png {
            let stride = width.checked_mul(4)?;
            let len = (stride as usize).checked_mul(height as usize)?;
            let converted = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, source).ok()?;
            let mut pixels = Vec::new();
            pixels.try_reserve_exact(len).ok()?;
            pixels.resize(len, 0);
            converted
                .CopyPixels(std::ptr::null(), stride, &mut pixels)
                .ok()?;

            let encoder = wic
                .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                .ok()?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
            let mut frame = None;
            encoder
                .CreateNewFrame(&mut frame, std::ptr::null_mut())
                .ok()?;
            let frame = frame?;
            frame.Initialize(None::<&IPropertyBag2>).ok()?;
            frame.SetSize(width, height).ok()?;
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            frame.SetPixelFormat(&mut fmt).ok()?;
            if fmt != GUID_WICPixelFormat32bppBGRA {
                return None;
            }
            if !color_contexts.is_empty()
                && let Err(e) = frame.SetColorContexts(color_contexts)
            {
                log::warn!("cannot preserve picked image color context: {e}");
            }
            frame.WritePixels(height, stride, &pixels).ok()?;
            frame.Commit().ok()?;
            encoder.Commit().ok()?;
        } else {
            let stride = width.checked_mul(3)?;
            let len = (stride as usize).checked_mul(height as usize)?;
            let mut bgr = Vec::new();
            bgr.try_reserve_exact(len).ok()?;
            if opaque {
                let converted =
                    WICConvertBitmapSource(&GUID_WICPixelFormat24bppBGR, source).ok()?;
                bgr.resize(len, 0);
                converted
                    .CopyPixels(std::ptr::null(), stride, &mut bgr)
                    .ok()?;
            } else {
                let bgra_stride = width.checked_mul(4)?;
                let bgra_len = (bgra_stride as usize).checked_mul(height as usize)?;
                let converted =
                    WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, source).ok()?;
                let mut pbgra = Vec::new();
                pbgra.try_reserve_exact(bgra_len).ok()?;
                pbgra.resize(bgra_len, 0);
                converted
                    .CopyPixels(std::ptr::null(), bgra_stride, &mut pbgra)
                    .ok()?;
                for px in pbgra.as_chunks::<4>().0 {
                    let bg = 255 - px[3];
                    bgr.push(px[0].saturating_add(bg));
                    bgr.push(px[1].saturating_add(bg));
                    bgr.push(px[2].saturating_add(bg));
                }
            }

            let encoder = wic
                .CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())
                .ok()?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
            let mut frame = None;
            let mut props: Option<IPropertyBag2> = None;
            encoder.CreateNewFrame(&mut frame, &mut props).ok()?;
            let frame = frame?;
            if let Some(ref bag) = props {
                let mut prop_name: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
                let desc = PROPBAG2 {
                    pstrName: PWSTR(prop_name.as_mut_ptr()),
                    ..Default::default()
                };
                let mut val = VARIANT::default();
                let inner = &mut *val.Anonymous.Anonymous;
                inner.vt = VT_R4;
                inner.Anonymous.fltVal = quality.0.clamp(0.0, 1.0);
                if let Err(e) = bag.Write(1, &desc, &val) {
                    log::warn!("cannot set WIC JPEG ImageQuality: {e}");
                }
            }
            frame.Initialize(props.as_ref()).ok()?;
            frame.SetSize(width, height).ok()?;
            let mut fmt = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut fmt).ok()?;
            if fmt != GUID_WICPixelFormat24bppBGR {
                return None;
            }
            if !color_contexts.is_empty()
                && let Err(e) = frame.SetColorContexts(color_contexts)
            {
                log::warn!("cannot preserve picked image color context: {e}");
            }
            frame.WritePixels(height, stride, &bgr).ok()?;
            frame.Commit().ok()?;
            encoder.Commit().ok()?;
        }

        let mut size = 0u64;
        stream.Seek(0, STREAM_SEEK_END, Some(&raw mut size)).ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let byte_len = u32::try_from(size).ok().filter(|&n| n > 0)?;
        let mut out = Vec::new();
        out.try_reserve_exact(byte_len as usize).ok()?;
        out.resize(byte_len as usize, 0);
        let mut read = 0u32;
        stream
            .Read(out.as_mut_ptr().cast(), byte_len, Some(&raw mut read))
            .ok()
            .ok()?;
        if read == 0 {
            return None;
        }
        out.truncate(read as usize);
        Some((out, out_size))
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::picker::PickFormat;
    use windows::Win32::Graphics::Imaging::{
        GUID_ContainerFormatBmp, GUID_ContainerFormatTiff, GUID_WICPixelFormat32bppBGRA,
    };

    use super::*;

    fn px(w: i32, h: i32) -> Size<DevicePixels> {
        Size::new(DevicePixels(w), DevicePixels(h))
    }

    fn encode_wic_bytes(
        container: &GUID,
        format: &GUID,
        width: u32,
        height: u32,
        bpp: u32,
        pixels: &[u8],
    ) -> Vec<u8> {
        with_wic(|wic| {
            let wic = wic.expect("WIC factory");
            // SAFETY: COM initialized by `with_wic`; `pixels` holds `height`
            // rows of `width * bpp` bytes.
            unsafe {
                let stream = SHCreateMemStream(None).expect("mem stream");
                let encoder = wic
                    .CreateEncoder(container, std::ptr::null())
                    .expect("encoder");
                encoder
                    .Initialize(&stream, WICBitmapEncoderNoCache)
                    .expect("encoder init");
                let mut frame = None;
                encoder
                    .CreateNewFrame(&mut frame, std::ptr::null_mut())
                    .expect("new frame");
                let frame = frame.expect("frame");
                frame
                    .Initialize(None::<&IPropertyBag2>)
                    .expect("frame init");
                frame.SetSize(width, height).expect("frame size");
                let mut fmt = *format;
                frame.SetPixelFormat(&mut fmt).expect("pixel format");
                assert_eq!(fmt, *format);
                frame
                    .WritePixels(height, width * bpp, pixels)
                    .expect("write pixels");
                frame.Commit().expect("frame commit");
                encoder.Commit().expect("encoder commit");
                let mut size = 0u64;
                stream
                    .Seek(0, STREAM_SEEK_END, Some(&raw mut size))
                    .expect("seek end");
                stream.Seek(0, STREAM_SEEK_SET, None).expect("seek start");
                let mut out = vec![0u8; size as usize];
                let mut read = 0u32;
                stream
                    .Read(out.as_mut_ptr().cast(), size as u32, Some(&raw mut read))
                    .ok()
                    .expect("read stream");
                out.truncate(read as usize);
                out
            }
        })
    }

    fn insert_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let mut app1 = Vec::with_capacity(36);
        app1.extend_from_slice(&[0xFF, 0xE1, 0x00, 0x22]);
        app1.extend_from_slice(b"Exif\0\0");
        app1.extend_from_slice(b"II");
        app1.extend_from_slice(&42u16.to_le_bytes());
        app1.extend_from_slice(&8u32.to_le_bytes());
        app1.extend_from_slice(&1u16.to_le_bytes());
        app1.extend_from_slice(&0x0112u16.to_le_bytes());
        app1.extend_from_slice(&3u16.to_le_bytes());
        app1.extend_from_slice(&1u32.to_le_bytes());
        app1.extend_from_slice(&orientation.to_le_bytes());
        app1.extend_from_slice(&[0, 0]);
        app1.extend_from_slice(&0u32.to_le_bytes());

        let mut out = Vec::with_capacity(jpeg.len() + app1.len());
        out.extend_from_slice(&jpeg[..2]);
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    fn decode_bgra_and_orientation(bytes: &[u8]) -> (u32, u32, u16, Vec<u8>) {
        with_wic(|wic| {
            let wic = wic.expect("WIC factory");
            // SAFETY: COM initialized by `with_wic`; `bytes` outlives COM objects.
            unsafe {
                let stream = wic.CreateStream().expect("stream");
                stream.InitializeFromMemory(bytes).expect("init stream");
                let decoder = wic
                    .CreateDecoderFromStream(
                        &stream,
                        std::ptr::null(),
                        WICDecodeMetadataCacheOnDemand,
                    )
                    .expect("decoder");
                let frame = decoder.GetFrame(0).expect("frame");
                let orientation = crate::image::exif_orientation(&frame);
                let converted =
                    WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &frame).expect("convert");
                let (mut w, mut h) = (0, 0);
                converted.GetSize(&mut w, &mut h).expect("size");
                let stride = w * 4;
                let mut data = vec![0u8; (stride * h) as usize];
                converted
                    .CopyPixels(std::ptr::null(), stride, &mut data)
                    .expect("copy pixels");
                (w, h, orientation, data)
            }
        })
    }

    fn sample_pixel_rgb(bgra: &[u8], width: u32, x: u32, y: u32) -> (u8, u8, u8) {
        let i = ((y * width + x) * 4) as usize;
        (bgra[i + 2], bgra[i + 1], bgra[i])
    }

    fn sample_pixel_bgra(bgra: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * width + x) * 4) as usize;
        [bgra[i], bgra[i + 1], bgra[i + 2], bgra[i + 3]]
    }

    fn textured_bgr(width: u32, height: u32) -> Vec<u8> {
        let mut bgr = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = (((x * 37) ^ (y * 17)) & 0xFF) as u8;
                let g = ((x * 13 + y * 53) & 0xFF) as u8;
                let b = ((x.wrapping_mul(y) ^ 0xA5) & 0xFF) as u8;
                bgr.extend_from_slice(&[b, g, r]);
            }
        }
        bgr
    }

    /// Four high-contrast solid quadrants (raw image space):
    /// top-left red, top-right green, bottom-left blue, bottom-right yellow.
    fn quadrant_bgr(width: u32, height: u32) -> Vec<u8> {
        let mut bgr = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let color = match (x < width / 2, y < height / 2) {
                    (true, true) => [0, 0, 255],
                    (false, true) => [0, 255, 0],
                    (true, false) => [255, 0, 0],
                    (false, false) => [0, 255, 255],
                };
                bgr.extend_from_slice(&color);
            }
        }
        bgr
    }

    fn is_dominant(rgb: (u8, u8, u8), expected: (u8, u8, u8)) -> bool {
        let dr = rgb.0.abs_diff(expected.0);
        let dg = rgb.1.abs_diff(expected.1);
        let db = rgb.2.abs_diff(expected.2);
        dr < 45 && dg < 45 && db < 45
    }

    /// Minimal GIF89a with a larger logical screen than its single image frame.
    fn subrect_gif(canvas_w: u16, canvas_h: u16, x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&canvas_w.to_le_bytes());
        gif.extend_from_slice(&canvas_h.to_le_bytes());
        gif.push(0x80); // Global Color Table, 2 colors.
        gif.push(0); // Background index 0.
        gif.push(0); // Aspect ratio.
        // Color 0: red, color 1: blue.
        gif.extend_from_slice(&[255, 0, 0, 0, 0, 255]);
        // Image descriptor for the sub-rectangle.
        gif.push(0x2C);
        gif.extend_from_slice(&x.to_le_bytes());
        gif.extend_from_slice(&y.to_le_bytes());
        gif.extend_from_slice(&w.to_le_bytes());
        gif.extend_from_slice(&h.to_le_bytes());
        gif.push(0x00); // No local color table.
        // LZW min code size = 2; emit a clear code before each pixel so the
        // dictionary never grows past 3-bit codes.
        let count = (w as usize) * (h as usize);
        gif.push(2);
        let mut codes = Vec::with_capacity(count * 2 + 2);
        for _ in 0..count {
            codes.push(4u8); // clear
            codes.push(1u8); // color 1 (blue)
        }
        codes.push(4u8); // clear
        codes.push(5u8); // EOI
        let mut bits = 0u32;
        let mut nbits = 0u8;
        let mut payload = Vec::new();
        for code in codes {
            bits |= u32::from(code) << nbits;
            nbits += 3;
            while nbits >= 8 {
                payload.push(bits as u8);
                bits >>= 8;
                nbits -= 8;
            }
        }
        if nbits > 0 {
            payload.push(bits as u8);
        }
        for chunk in payload.chunks(255) {
            gif.push(chunk.len() as u8);
            gif.extend_from_slice(chunk);
        }
        gif.push(0); // Block terminator.
        gif.push(0x3B); // Trailer.
        gif
    }

    fn minimal_heic_bytes(width: u32, height: u32) -> Vec<u8> {
        fn box_bytes(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(8 + payload.len());
            out.extend_from_slice(&(8u32 + payload.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            out
        }
        let ftyp = box_bytes(b"ftyp", b"heic\x00\x00\x00\x00heic");
        let mut ispe_payload = Vec::with_capacity(12);
        ispe_payload.extend_from_slice(&[0, 0, 0, 0]);
        ispe_payload.extend_from_slice(&width.to_be_bytes());
        ispe_payload.extend_from_slice(&height.to_be_bytes());
        let ispe = box_bytes(b"ispe", &ispe_payload);
        let ipco = box_bytes(b"ipco", &ispe);
        let iprp = box_bytes(b"iprp", &ipco);
        let mut meta_payload = Vec::with_capacity(4 + iprp.len());
        meta_payload.extend_from_slice(&[0, 0, 0, 0]);
        meta_payload.extend_from_slice(&iprp);
        let meta = box_bytes(b"meta", &meta_payload);
        let mut out = Vec::with_capacity(ftyp.len() + meta.len());
        out.extend_from_slice(&ftyp);
        out.extend_from_slice(&meta);
        out
    }

    #[test]
    fn keeps_compatible_jpeg_and_png_without_reencoding() {
        let jpeg = encode_wic_bytes(
            &GUID_ContainerFormatJpeg,
            &GUID_WICPixelFormat24bppBGR,
            16,
            12,
            3,
            &textured_bgr(16, 12),
        );
        let png = encode_wic_bytes(
            &GUID_ContainerFormatPng,
            &GUID_WICPixelFormat32bppBGRA,
            10,
            8,
            4,
            &vec![255; 10 * 8 * 4],
        );
        let request = PickRequest::default();
        with_wic(|wic| {
            let jpeg_file =
                prepare_with_wic(wic, jpeg.clone(), "photo.jpeg", &request).expect("jpeg");
            assert_eq!(jpeg_file.mime, "image/jpeg");
            assert_eq!(jpeg_file.name, "photo.jpeg");
            assert_eq!(jpeg_file.size, px(16, 12));
            assert_eq!(&jpeg_file.data[..], jpeg.as_slice());

            let png_file = prepare_with_wic(wic, png.clone(), "icon.png", &request).expect("png");
            assert_eq!(png_file.mime, "image/png");
            assert_eq!(png_file.name, "icon.png");
            assert_eq!(png_file.size, px(10, 8));
            assert_eq!(&png_file.data[..], png.as_slice());
        });
    }

    #[test]
    fn reports_exif_oriented_size_when_kept_and_rotates_upright_when_reencoded() {
        let (w, h) = (32, 64);
        let raw_jpeg = encode_wic_bytes(
            &GUID_ContainerFormatJpeg,
            &GUID_WICPixelFormat24bppBGR,
            w,
            h,
            3,
            &quadrant_bgr(w, h),
        );
        let red = (255, 0, 0);
        let green = (0, 255, 0);
        let blue = (0, 0, 255);
        let yellow = (255, 255, 0);
        let cases = [
            // (orientation, expected_w, expected_h, TL, TR, BL, BR)
            (1, 32, 64, red, green, blue, yellow),
            (2, 32, 64, green, red, yellow, blue),
            (3, 32, 64, yellow, blue, green, red),
            (4, 32, 64, blue, yellow, red, green),
            (5, 64, 32, red, blue, green, yellow),
            (6, 64, 32, blue, red, yellow, green),
            (7, 64, 32, yellow, green, blue, red),
            (8, 64, 32, green, yellow, red, blue),
        ];

        with_wic(|wic| {
            for (orientation, exp_w, exp_h, tl, tr, bl, br) in cases {
                let oriented = insert_exif_orientation(&raw_jpeg, orientation);

                // Kept: reports oriented size and retains original bytes.
                let kept =
                    prepare_with_wic(wic, oriented.clone(), "pic.jpg", &PickRequest::default())
                        .expect("kept");
                assert_eq!(kept.size, px(exp_w as i32, exp_h as i32));
                assert_eq!(&kept.data[..], oriented.as_slice());

                // Scaled: rotates pixels upright and strips EXIF orientation.
                let mut scale_req = PickRequest::default();
                scale_req.max_dimension = Some(DevicePixels(32));
                let scaled =
                    prepare_with_wic(wic, oriented.clone(), "pic.jpg", &scale_req).expect("scaled");
                let (sw, sh) = if exp_w > exp_h { (32, 16) } else { (16, 32) };
                assert_eq!(scaled.mime, "image/jpeg");
                assert_eq!(scaled.size, px(sw as i32, sh as i32));
                let (dw, dh, out_ori, bgra) = decode_bgra_and_orientation(&scaled.data);
                assert_eq!((dw, dh, out_ori), (sw, sh, 1));
                let (x0, x1) = (2, sw - 3);
                let (y0, y1) = (2, sh - 3);
                assert!(
                    is_dominant(sample_pixel_rgb(&bgra, dw, x0, y0), tl),
                    "orientation {orientation} scaled TL got {:?}",
                    sample_pixel_rgb(&bgra, dw, x0, y0)
                );
                assert!(
                    is_dominant(sample_pixel_rgb(&bgra, dw, x1, y0), tr),
                    "orientation {orientation} scaled TR got {:?}",
                    sample_pixel_rgb(&bgra, dw, x1, y0)
                );
                assert!(
                    is_dominant(sample_pixel_rgb(&bgra, dw, x0, y1), bl),
                    "orientation {orientation} scaled BL got {:?}",
                    sample_pixel_rgb(&bgra, dw, x0, y1)
                );
                assert!(
                    is_dominant(sample_pixel_rgb(&bgra, dw, x1, y1), br),
                    "orientation {orientation} scaled BR got {:?}",
                    sample_pixel_rgb(&bgra, dw, x1, y1)
                );

                // Quality-only re-encode: same oriented size, upright pixels, EXIF stripped.
                let mut qual_req = PickRequest::default();
                qual_req.quality = Some(Percentage(0.95));
                let reenc =
                    prepare_with_wic(wic, oriented, "pic.jpg", &qual_req).expect("reencoded");
                assert_eq!(reenc.size, px(exp_w as i32, exp_h as i32));
                let (dw, dh, out_ori, _) = decode_bgra_and_orientation(&reenc.data);
                assert_eq!((dw, dh, out_ori), (exp_w, exp_h, 1));
            }
        });
    }

    #[test]
    fn scales_png_keeping_png_format_and_transparency() {
        let (w, h) = (40u32, 20u32);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if x < w / 2 {
                    // Pure transparent on the left half.
                    bgra[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    // Bright red with semi-transparency on the right half.
                    bgra[i..i + 4].copy_from_slice(&[0, 0, 255, 128]);
                }
            }
        }
        let png = encode_wic_bytes(
            &GUID_ContainerFormatPng,
            &GUID_WICPixelFormat32bppBGRA,
            w,
            h,
            4,
            &bgra,
        );
        with_wic(|wic| {
            // Quality alone does not re-encode PNG.
            let mut qual_req = PickRequest::default();
            qual_req.quality = Some(Percentage(0.4));
            let kept =
                prepare_with_wic(wic, png.clone(), "sprite.png", &qual_req).expect("kept png");
            assert_eq!(&kept.data[..], png.as_slice());

            // maxDimension scales PNG and keeps PNG format and straight alpha.
            let mut scale_req = PickRequest::default();
            scale_req.max_dimension = Some(DevicePixels(20));
            let scaled = prepare_with_wic(wic, png, "sprite.png", &scale_req).expect("scaled png");
            assert_eq!(scaled.mime, "image/png");
            assert_eq!(scaled.name, "sprite.png");
            assert_eq!(scaled.size, px(20, 10));
            let (dw, dh, _, out) = decode_bgra_and_orientation(&scaled.data);
            assert_eq!((dw, dh), (20, 10));
            let left = sample_pixel_bgra(&out, dw, 2, 5);
            assert_eq!(left[3], 0, "transparent side stayed transparent");
            let right = sample_pixel_bgra(&out, dw, 17, 5);
            assert!(
                right[3] >= 120 && right[3] <= 136,
                "alpha preserved: {right:?}"
            );
            assert!(
                right[2] > 230 && right[1] < 20 && right[0] < 20,
                "straight RGB preserved without darkening: {right:?}"
            );
        });
    }

    #[test]
    fn reencodes_jpeg_honoring_quality() {
        let (w, h) = (128u32, 96u32);
        let jpeg = encode_wic_bytes(
            &GUID_ContainerFormatJpeg,
            &GUID_WICPixelFormat24bppBGR,
            w,
            h,
            3,
            &textured_bgr(w, h),
        );
        with_wic(|wic| {
            let mut low_req = PickRequest::default();
            low_req.quality = Some(Percentage(0.2));
            let low = prepare_with_wic(wic, jpeg.clone(), "tex.jpg", &low_req).expect("low");

            let mut high_req = PickRequest::default();
            high_req.quality = Some(Percentage(0.95));
            let high = prepare_with_wic(wic, jpeg, "tex.jpg", &high_req).expect("high");

            assert_eq!(low.mime, "image/jpeg");
            assert_eq!(high.mime, "image/jpeg");
            assert_eq!(low.size, px(w as i32, h as i32));
            assert_eq!(high.size, px(w as i32, h as i32));
            assert!(
                low.data.len() < high.data.len(),
                "expected quality 0.2 ({}) < quality 0.95 ({})",
                low.data.len(),
                high.data.len()
            );
        });
    }

    #[test]
    fn converts_bmp_and_tiff_in_compatible_mode_and_keeps_in_current_mode() {
        let bmp = encode_wic_bytes(
            &GUID_ContainerFormatBmp,
            &GUID_WICPixelFormat24bppBGR,
            24,
            12,
            3,
            &quadrant_bgr(24, 12),
        );
        // Transparent TIFF: left half transparent, right half solid blue.
        let (tw, th) = (24u32, 12u32);
        let mut tiff_bgra = vec![0u8; (tw * th * 4) as usize];
        for y in 0..th {
            for x in 0..tw {
                let i = ((y * tw + x) * 4) as usize;
                if x < tw / 2 {
                    tiff_bgra[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    tiff_bgra[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
                }
            }
        }
        let tiff = encode_wic_bytes(
            &GUID_ContainerFormatTiff,
            &GUID_WICPixelFormat32bppBGRA,
            tw,
            th,
            4,
            &tiff_bgra,
        );

        with_wic(|wic| {
            let compatible = PickRequest::default();
            let bmp_jpg =
                prepare_with_wic(wic, bmp.clone(), "scan.bmp", &compatible).expect("bmp->jpg");
            assert_eq!(bmp_jpg.mime, "image/jpeg");
            assert_eq!(bmp_jpg.name, "scan.jpg");
            assert_eq!(bmp_jpg.size, px(24, 12));
            assert!(bmp_jpg.data.starts_with(&[0xFF, 0xD8]));

            let tiff_jpg =
                prepare_with_wic(wic, tiff.clone(), "layer.tif", &compatible).expect("tiff->jpg");
            assert_eq!(tiff_jpg.mime, "image/jpeg");
            assert_eq!(tiff_jpg.name, "layer.jpg");
            assert_eq!(tiff_jpg.size, px(24, 12));
            let (dw, _, _, decoded) = decode_bgra_and_orientation(&tiff_jpg.data);
            let transparent_side = sample_pixel_rgb(&decoded, dw, 3, 6);
            assert!(
                is_dominant(transparent_side, (255, 255, 255)),
                "transparent TIFF must composite over white, got {transparent_side:?}"
            );
            let blue_side = sample_pixel_rgb(&decoded, dw, 20, 6);
            assert!(
                is_dominant(blue_side, (0, 0, 255)),
                "opaque side preserved, got {blue_side:?}"
            );

            let mut current = PickRequest::default();
            current.format = PickFormat::Current;
            let kept_bmp =
                prepare_with_wic(wic, bmp.clone(), "scan.bmp", &current).expect("kept bmp");
            assert_eq!(kept_bmp.mime, "image/bmp");
            assert_eq!(kept_bmp.name, "scan.bmp");
            assert_eq!(&kept_bmp.data[..], bmp.as_slice());

            current.max_dimension = Some(DevicePixels(12));
            let scaled_bmp = prepare_with_wic(wic, bmp, "scan.bmp", &current).expect("scaled bmp");
            assert_eq!(scaled_bmp.mime, "image/jpeg");
            assert_eq!(scaled_bmp.name, "scan.jpg");
            assert_eq!(scaled_bmp.size, px(12, 6));
        });
    }

    #[test]
    fn gif_keeps_logical_size_and_scales_subframe_gif_to_jpeg() {
        let gif = subrect_gif(40, 20, 8, 4, 16, 12);
        with_wic(|wic| {
            let kept = prepare_with_wic(wic, gif.clone(), "anim.gif", &PickRequest::default())
                .expect("kept gif");
            assert_eq!(kept.mime, "image/gif");
            assert_eq!(kept.size, px(40, 20));
            assert_eq!(&kept.data[..], gif.as_slice());

            let mut scale_req = PickRequest::default();
            scale_req.max_dimension = Some(DevicePixels(20));
            let scaled = prepare_with_wic(wic, gif, "anim.gif", &scale_req).expect("scaled gif");
            assert_eq!(scaled.mime, "image/jpeg");
            assert_eq!(scaled.name, "anim.jpg");
            assert_eq!(scaled.size, px(20, 10));
            assert!(scaled.data.starts_with(&[0xFF, 0xD8]));
            let (dw, dh, _, out) = decode_bgra_and_orientation(&scaled.data);
            assert_eq!((dw, dh), (20, 10));
            let inside = sample_pixel_rgb(&out, dw, 8, 5);
            let outside = sample_pixel_rgb(&out, dw, 1, 1);
            assert!(
                is_dominant(inside, (0, 0, 255)),
                "subrect GIF inside pixel got {inside:?}, outside got {outside:?}"
            );
            assert!(
                is_dominant(outside, (255, 255, 255)),
                "subrect GIF outside pixel got {outside:?}, inside got {inside:?}"
            );
        });
    }

    #[cfg(feature = "webp")]
    #[test]
    fn image_crate_fallback_scales_webp_without_wic_codec() {
        let (w, h) = (32u32, 16u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                if x < w / 2 {
                    rgba[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba[i..i + 4].copy_from_slice(&[0, 255, 0, 255]);
                }
            }
        }
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .encode(&rgba, w, h, image::ExtendedColorType::Rgba8)
            .expect("encode webp");

        with_wic(|wic| {
            let wic = wic.expect("WIC factory");
            let probed = probe_image_crate(&webp, "shot.webp").expect("probe webp");
            assert_eq!(probed, ("image/webp", px(32, 16)));
            let source = Picked {
                wic: Some(wic),
                bytes: webp,
                mime: probed.0,
                size: probed.1,
                decoder: Decoder::ImageCrate,
            };
            let mut req = PickRequest::default();
            req.max_dimension = Some(DevicePixels(16));
            let file = nsh_core::picker::prepare_image(source, "shot.webp", &req).expect("scaled");
            assert_eq!(file.mime, "image/jpeg");
            assert_eq!(file.name, "shot.jpg");
            assert_eq!(file.size, px(16, 8));
            let (dw, dh, _, out) = decode_bgra_and_orientation(&file.data);
            assert_eq!((dw, dh), (16, 8));
            assert!(is_dominant(
                sample_pixel_rgb(&out, dw, 2, 4),
                (255, 255, 255)
            ));
            assert!(is_dominant(sample_pixel_rgb(&out, dw, 13, 4), (0, 255, 0)));
        });
    }

    #[test]
    fn handles_missing_codec_heic_gracefully_and_rejects_corrupt_bytes() {
        let heic = minimal_heic_bytes(400, 300);
        with_wic(|wic| {
            // `Current` keeps the original HEIC bytes with its header size.
            let mut current = PickRequest::default();
            current.format = PickFormat::Current;
            let kept =
                prepare_with_wic(wic, heic.clone(), "IMG_1.HEIC", &current).expect("kept heic");
            assert_eq!(kept.mime, "image/heic");
            assert_eq!(kept.name, "IMG_1.HEIC");
            assert_eq!(kept.size, px(400, 300));
            assert_eq!(&kept.data[..], heic.as_slice());

            // `Compatible` requires conversion; without a HEIC codec it returns None
            // rather than leaking an unencoded HEIC.
            assert!(prepare_with_wic(wic, heic, "IMG_1.HEIC", &PickRequest::default()).is_none());

            // Corrupt bytes are always rejected.
            assert!(
                prepare_with_wic(
                    wic,
                    b"not an image at all".to_vec(),
                    "bad.jpg",
                    &PickRequest::default()
                )
                .is_none()
            );
            assert!(
                prepare_with_wic(wic, Vec::new(), "empty.png", &PickRequest::default()).is_none()
            );
        });
    }

    #[test]
    fn prepare_files_respects_limit_preserves_order_and_last_modified() {
        let dir = std::env::temp_dir().join(format!("nsh-win-picker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let a = dir.join("first.bmp");
        let bad = dir.join("bad.png");
        let b = dir.join("second.png");
        let c = dir.join("third.jpg");
        let bmp = encode_wic_bytes(
            &GUID_ContainerFormatBmp,
            &GUID_WICPixelFormat24bppBGR,
            10,
            10,
            3,
            &quadrant_bgr(10, 10),
        );
        let png = encode_wic_bytes(
            &GUID_ContainerFormatPng,
            &GUID_WICPixelFormat32bppBGRA,
            8,
            6,
            4,
            &[255; 8 * 6 * 4],
        );
        let jpeg = encode_wic_bytes(
            &GUID_ContainerFormatJpeg,
            &GUID_WICPixelFormat24bppBGR,
            12,
            8,
            3,
            &textured_bgr(12, 8),
        );
        std::fs::write(&a, &bmp).expect("write a");
        std::fs::write(&bad, b"garbage").expect("write bad");
        std::fs::write(&b, &png).expect("write b");
        std::fs::write(&c, &jpeg).expect("write c");

        let req = PickRequest::new(true, 3);
        let files = prepare_files(&[a, bad, b, c], &req);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(files.len(), 2);
        assert_eq!(
            (files[0].name.as_str(), files[0].mime.as_str()),
            ("first.jpg", "image/jpeg")
        );
        assert_eq!(
            (files[1].name.as_str(), files[1].mime.as_str()),
            ("second.png", "image/png")
        );
        assert!(files[0].last_modified.is_some());
        assert!(files[1].last_modified.is_some());
    }

    #[test]
    fn dialog_extensions_cover_all_supported_image_formats() {
        let mut expected = [
            "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "avif", "tif", "tiff", "bmp",
            "jpe",
        ];
        let mut actual = EXTENSIONS;
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    fn minimal_icc_profile(color_space: &[u8; 4]) -> Vec<u8> {
        let mut tags: Vec<([u8; 4], Vec<u8>)> = Vec::new();
        let make_desc = |label: &[u8]| {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"desc");
            buf.extend_from_slice(&0u32.to_be_bytes());
            buf.extend_from_slice(&((label.len() + 1) as u32).to_be_bytes());
            buf.extend_from_slice(label);
            buf.push(0);
            // Unicode localizable count (0) and ScriptCode header (2 + 1 + 67 zero bytes).
            buf.extend_from_slice(&[0u8; 4 + 4 + 2 + 1 + 67]);
            buf
        };
        let make_text = |s: &[u8]| {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"text");
            buf.extend_from_slice(&0u32.to_be_bytes());
            buf.extend_from_slice(s);
            buf.push(0);
            buf
        };
        let make_xyz = |x: i32, y: i32, z: i32| {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"XYZ ");
            buf.extend_from_slice(&0u32.to_be_bytes());
            buf.extend_from_slice(&x.to_be_bytes());
            buf.extend_from_slice(&y.to_be_bytes());
            buf.extend_from_slice(&z.to_be_bytes());
            buf
        };
        let make_curv_gamma = |gamma_u8fixed8: u16| {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"curv");
            buf.extend_from_slice(&0u32.to_be_bytes());
            buf.extend_from_slice(&1u32.to_be_bytes());
            buf.extend_from_slice(&gamma_u8fixed8.to_be_bytes());
            buf
        };

        let make_lut8 = |in_ch: u8, out_ch: u8| {
            let mut buf = Vec::new();
            buf.extend_from_slice(b"mft1");
            buf.extend_from_slice(&0u32.to_be_bytes());
            buf.push(in_ch);
            buf.push(out_ch);
            buf.push(2); // 2x2... grid
            buf.push(0);
            // 3x3 identity matrix in s15Fixed16.
            for row in 0..3 {
                for col in 0..3 {
                    let v = if row == col { 0x0001_0000i32 } else { 0 };
                    buf.extend_from_slice(&v.to_be_bytes());
                }
            }
            for _ in 0..in_ch {
                buf.extend(0u8..=255);
            }
            let clut_points = 2usize.pow(u32::from(in_ch));
            buf.resize(buf.len() + clut_points * usize::from(out_ch), 128);
            for _ in 0..out_ch {
                buf.extend(0u8..=255);
            }
            buf
        };

        let is_rgb = color_space == b"RGB ";
        tags.push((
            *b"desc",
            make_desc(if is_rgb { b"Test RGB" } else { b"Test CMYK" }),
        ));
        tags.push((*b"cprt", make_text(b"none")));
        tags.push((*b"wtpt", make_xyz(0x0000_F6D6, 0x0001_0000, 0x0000_D32D)));
        if is_rgb {
            tags.push((*b"rXYZ", make_xyz(0x0000_6FA2, 0x0000_38F5, 0x0000_0390)));
            tags.push((*b"gXYZ", make_xyz(0x0000_6299, 0x0000_B785, 0x0000_18DA)));
            tags.push((*b"bXYZ", make_xyz(0x0000_24A0, 0x0000_0F84, 0x0000_B6CF)));
            let trc = make_curv_gamma(0x0233); // gamma 2.2
            tags.push((*b"rTRC", trc.clone()));
            tags.push((*b"gTRC", trc.clone()));
            tags.push((*b"bTRC", trc));
        } else {
            let a2b = make_lut8(4, 3);
            let b2a = make_lut8(3, 4);
            tags.push((*b"A2B0", a2b.clone()));
            tags.push((*b"B2A0", b2a.clone()));
            tags.push((*b"A2B1", a2b.clone()));
            tags.push((*b"B2A1", b2a.clone()));
            tags.push((*b"A2B2", a2b));
            tags.push((*b"B2A2", b2a));
            tags.push((*b"gamt", make_lut8(3, 1)));
        }

        let mut header = vec![0u8; 128];
        header[8..12].copy_from_slice(&[0x02, 0x10, 0x00, 0x00]); // v2.1.0
        header[12..16].copy_from_slice(if is_rgb { b"mntr" } else { b"prtr" });
        header[16..20].copy_from_slice(color_space);
        header[20..24].copy_from_slice(b"XYZ ");
        for (i, field) in [2020u16, 1, 1, 0, 0, 0].into_iter().enumerate() {
            header[24 + i * 2..26 + i * 2].copy_from_slice(&field.to_be_bytes());
        }
        header[36..40].copy_from_slice(b"acsp");
        header[40..44].copy_from_slice(b"MSFT");
        header[68..72].copy_from_slice(&0x0000_F6D6u32.to_be_bytes());
        header[72..76].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        header[76..80].copy_from_slice(&0x0000_D32Du32.to_be_bytes());

        let mut table = Vec::new();
        table.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        let mut data = Vec::new();
        let data_base = 128 + 4 + tags.len() * 12;
        for (sig, payload) in &tags {
            let offset = (data_base + data.len()) as u32;
            let size = payload.len() as u32;
            table.extend_from_slice(sig);
            table.extend_from_slice(&offset.to_be_bytes());
            table.extend_from_slice(&size.to_be_bytes());
            data.extend_from_slice(payload);
            while !data.len().is_multiple_of(4) {
                data.push(0);
            }
        }

        let mut profile = Vec::with_capacity(data_base + data.len());
        profile.extend_from_slice(&header);
        profile.extend_from_slice(&table);
        profile.extend_from_slice(&data);
        let total = profile.len() as u32;
        profile[0..4].copy_from_slice(&total.to_be_bytes());
        profile
    }

    fn encode_wic_bytes_with_icc(
        container: &GUID,
        format: &GUID,
        width: u32,
        height: u32,
        bpp: u32,
        pixels: &[u8],
        icc: &[u8],
    ) -> Vec<u8> {
        with_wic(|wic| {
            let wic = wic.expect("WIC factory");
            // SAFETY: COM initialized by `with_wic`; `pixels` holds `height`
            // rows of `width * bpp` bytes and `icc` outlives initialization.
            unsafe {
                let stream = SHCreateMemStream(None).expect("mem stream");
                let encoder = wic
                    .CreateEncoder(container, std::ptr::null())
                    .expect("encoder");
                encoder
                    .Initialize(&stream, WICBitmapEncoderNoCache)
                    .expect("encoder init");
                let mut frame = None;
                encoder
                    .CreateNewFrame(&mut frame, std::ptr::null_mut())
                    .expect("new frame");
                let frame = frame.expect("frame");
                frame
                    .Initialize(None::<&IPropertyBag2>)
                    .expect("frame init");
                frame.SetSize(width, height).expect("frame size");
                let mut fmt = *format;
                frame.SetPixelFormat(&mut fmt).expect("pixel format");
                assert_eq!(fmt, *format);
                let ctx = wic.CreateColorContext().expect("color context");
                ctx.InitializeFromMemory(icc).expect("init icc");
                frame.SetColorContexts(&[Some(ctx)]).expect("set icc");
                frame
                    .WritePixels(height, width * bpp, pixels)
                    .expect("write pixels");
                frame.Commit().expect("frame commit");
                encoder.Commit().expect("encoder commit");
                let mut size = 0u64;
                stream
                    .Seek(0, STREAM_SEEK_END, Some(&raw mut size))
                    .expect("seek end");
                stream.Seek(0, STREAM_SEEK_SET, None).expect("seek start");
                let mut out = vec![0u8; size as usize];
                let mut read = 0u32;
                stream
                    .Read(out.as_mut_ptr().cast(), size as u32, Some(&raw mut read))
                    .ok()
                    .expect("read stream");
                out.truncate(read as usize);
                out
            }
        })
    }

    fn read_icc_profiles(bytes: &[u8]) -> Vec<Vec<u8>> {
        with_wic(|wic| {
            let wic = wic.expect("WIC factory");
            // SAFETY: COM initialized by `with_wic`; `bytes` outlives COM objects.
            unsafe {
                let stream = wic.CreateStream().expect("stream");
                stream.InitializeFromMemory(bytes).expect("init stream");
                let decoder = wic
                    .CreateDecoderFromStream(
                        &stream,
                        std::ptr::null(),
                        WICDecodeMetadataCacheOnDemand,
                    )
                    .expect("decoder");
                let frame = decoder.GetFrame(0).expect("frame");
                frame_color_contexts(wic, &frame)
                    .into_iter()
                    .filter_map(|entry| color_context_profile_bytes(&entry?))
                    .collect()
            }
        })
    }

    fn uncompressed_tiff_orientation_6(
        width: u32,
        height: u32,
        samples_per_pixel: u16,
        bits_per_sample: u16,
        photometric: u16,
        pixels: &[u8],
    ) -> Vec<u8> {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        let entry = |buf: &mut Vec<u8>, tag: u16, ty: u16, count: u32, val: u32| {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&ty.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        };
        let entry_count = 10u16;
        let bps_offset = 8 + 2 + u32::from(entry_count) * 12 + 4;
        let bps_bytes = u32::from(samples_per_pixel) * 2;
        let strip_offset = bps_offset + bps_bytes;
        tiff.extend_from_slice(&entry_count.to_le_bytes());
        entry(&mut tiff, 256, 4, 1, width);
        entry(&mut tiff, 257, 4, 1, height);
        entry(
            &mut tiff,
            258,
            3,
            u32::from(samples_per_pixel),
            if samples_per_pixel <= 2 {
                u32::from(bits_per_sample)
            } else {
                bps_offset
            },
        );
        entry(&mut tiff, 259, 3, 1, 1); // Uncompressed
        entry(&mut tiff, 262, 3, 1, u32::from(photometric));
        entry(&mut tiff, 273, 4, 1, strip_offset);
        entry(&mut tiff, 274, 3, 1, 6); // Orientation = 6 (90° CW)
        entry(&mut tiff, 277, 3, 1, u32::from(samples_per_pixel));
        entry(&mut tiff, 278, 4, 1, height);
        entry(&mut tiff, 279, 4, 1, pixels.len() as u32);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        for _ in 0..samples_per_pixel {
            tiff.extend_from_slice(&bits_per_sample.to_le_bytes());
        }
        tiff.extend_from_slice(pixels);
        tiff
    }

    #[test]
    fn preserves_rgb_icc_profile_on_jpeg_and_png_reencode() {
        let rgb_icc = minimal_icc_profile(b"RGB ");
        assert!(is_rgb_icc_profile(&rgb_icc));

        let jpeg = encode_wic_bytes_with_icc(
            &GUID_ContainerFormatJpeg,
            &GUID_WICPixelFormat24bppBGR,
            32,
            24,
            3,
            &textured_bgr(32, 24),
            &rgb_icc,
        );
        let png = encode_wic_bytes_with_icc(
            &GUID_ContainerFormatPng,
            &GUID_WICPixelFormat32bppBGRA,
            32,
            24,
            4,
            &vec![200; 32 * 24 * 4],
            &rgb_icc,
        );
        assert_eq!(read_icc_profiles(&jpeg), vec![rgb_icc.clone()]);
        assert_eq!(read_icc_profiles(&png), vec![rgb_icc.clone()]);

        with_wic(|wic| {
            let mut qual_req = PickRequest::default();
            qual_req.quality = Some(Percentage(0.8));
            let reenc = prepare_with_wic(wic, jpeg.clone(), "p3.jpg", &qual_req).expect("jpeg");
            assert_eq!(reenc.mime, "image/jpeg");
            assert_eq!(read_icc_profiles(&reenc.data), vec![rgb_icc.clone()]);

            let mut scale_req = PickRequest::default();
            scale_req.max_dimension = Some(DevicePixels(16));
            let scaled_jpg =
                prepare_with_wic(wic, jpeg, "p3.jpg", &scale_req).expect("scaled jpeg");
            assert_eq!(scaled_jpg.size, px(16, 12));
            assert_eq!(read_icc_profiles(&scaled_jpg.data), vec![rgb_icc.clone()]);

            let scaled_png = prepare_with_wic(wic, png, "p3.png", &scale_req).expect("scaled png");
            assert_eq!(scaled_png.mime, "image/png");
            assert_eq!(scaled_png.size, px(16, 12));
            assert_eq!(read_icc_profiles(&scaled_png.data), vec![rgb_icc]);
        });
    }

    #[test]
    fn drops_cmyk_icc_profile_when_converting_to_rgb_jpeg() {
        let cmyk_icc = minimal_icc_profile(b"CMYK");
        assert!(!is_rgb_icc_profile(&cmyk_icc));
        assert!(is_cmyk_wic_format(&GUID_WICPixelFormat32bppCMYK));

        let cmyk_pixels = vec![0u8; 16 * 12 * 4];
        let cmyk_tiff = encode_wic_bytes_with_icc(
            &GUID_ContainerFormatTiff,
            &GUID_WICPixelFormat32bppCMYK,
            16,
            12,
            4,
            &cmyk_pixels,
            &cmyk_icc,
        );
        assert_eq!(read_icc_profiles(&cmyk_tiff), vec![cmyk_icc]);

        with_wic(|wic| {
            let wic_ref = wic.expect("WIC factory");
            // SAFETY: COM initialized by `with_wic`; `cmyk_tiff` outlives COM objects.
            unsafe {
                let stream = wic_ref.CreateStream().expect("stream");
                stream
                    .InitializeFromMemory(&cmyk_tiff)
                    .expect("init stream");
                let decoder = wic_ref
                    .CreateDecoderFromStream(
                        &stream,
                        std::ptr::null(),
                        WICDecodeMetadataCacheOnDemand,
                    )
                    .expect("decoder");
                let frame = decoder.GetFrame(0).expect("frame");
                assert!(
                    rgb_color_contexts(wic_ref, &frame, Some(&GUID_WICPixelFormat32bppCMYK))
                        .is_empty()
                );
            }
            let converted = prepare_with_wic(wic, cmyk_tiff, "print.tif", &PickRequest::default())
                .expect("cmyk tiff -> jpeg");
            assert_eq!(converted.mime, "image/jpeg");
            assert_eq!(converted.size, px(16, 12));
            assert!(converted.data.starts_with(&[0xFF, 0xD8]));
            assert!(
                read_icc_profiles(&converted.data).is_empty(),
                "CMYK profile must not be attached to RGB JPEG output"
            );
        });
    }

    #[test]
    fn rotates_cached_cmyk_and_16bit_tiff_with_exif_orientation() {
        // 8x16 16-bit RGB uncompressed TIFF, EXIF orientation 6 -> 16x8.
        let mut rgb16 = Vec::with_capacity(8 * 16 * 6);
        for _ in 0..(8 * 16) {
            rgb16.extend_from_slice(&0xFFFFu16.to_le_bytes()); // R
            rgb16.extend_from_slice(&0x4000u16.to_le_bytes()); // G
            rgb16.extend_from_slice(&0x2000u16.to_le_bytes()); // B
        }
        let tiff16 = uncompressed_tiff_orientation_6(8, 16, 3, 16, 2, &rgb16);

        // 8x16 8-bit CMYK uncompressed TIFF, EXIF orientation 6 -> 16x8.
        let cmyk = [255u8, 0, 0, 0].repeat(8 * 16);
        let tiff_cmyk = uncompressed_tiff_orientation_6(8, 16, 4, 8, 5, &cmyk);

        with_wic(|wic| {
            let out16 = prepare_with_wic(wic, tiff16, "wide16.tif", &PickRequest::default())
                .expect("16-bit rotated tiff");
            assert_eq!(out16.mime, "image/jpeg");
            assert_eq!(out16.size, px(16, 8));
            assert!(out16.data.starts_with(&[0xFF, 0xD8]));
            let (dw, dh, ori, _) = decode_bgra_and_orientation(&out16.data);
            assert_eq!((dw, dh, ori), (16, 8, 1));

            let out_cmyk = prepare_with_wic(wic, tiff_cmyk, "cmyk.tif", &PickRequest::default())
                .expect("cmyk rotated tiff");
            assert_eq!(out_cmyk.mime, "image/jpeg");
            assert_eq!(out_cmyk.size, px(16, 8));
            assert!(out_cmyk.data.starts_with(&[0xFF, 0xD8]));
            let (dw, dh, ori, _) = decode_bgra_and_orientation(&out_cmyk.data);
            assert_eq!((dw, dh, ori), (16, 8, 1));
        });
    }
}
