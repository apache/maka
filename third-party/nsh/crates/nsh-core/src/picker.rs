//! The system's pickers (`nsh`'s `Picker.pickImages` and
//! `Picker.pickFiles`): the user picks photos or files of any type, which
//! reach the app as `File`s whose bytes stay native. Folders are picked by
//! path with [`crate::file_dialog::FileDialog`] (`nsh/desktop`'s
//! `FileDialog.openFolder`) and read with the file system APIs.
//!
//! A pick is a [`Command::PickImages`](crate::Command::PickImages) on the
//! root with a [`PickRequest`]; the platform shows its picker (iOS
//! `PHPickerViewController`, Android's Photo Picker, an open panel on the
//! desktops, `<input type=file>` on the web), prepares the picked images as
//! the request says ([`PickRequest::needs_encoding`]: HEIC and other formats
//! browsers do not show become JPEG, images larger than
//! [`PickRequest::max_dimension`] are scaled down) and answers with the
//! root's [`EventKind::Pick`](crate::EventKind::Pick), whose
//! [`EventPayload::Picked`](crate::EventPayload::Picked) carries the files'
//! bytes ([`PickedFile`]). A cancelled picker answers with no files.
//!
//! A pick of files is a [`Command::PickFiles`](crate::Command::PickFiles) with
//! a [`FilePickRequest`]; the platform shows its picker for documents (iOS
//! `UIDocumentPickerViewController`, Android's `ACTION_OPEN_DOCUMENT`, the
//! open dialog on the desktops, `<input type=file>` on the web) and answers
//! with the same event, each file's bytes as they are and its name kept. A
//! file larger than the request reads ([`FilePickRequest::size_limit`]: the
//! app's [`FilePickRequest::max_size`], at most [`MAX_PICKED_FILE_BYTES`])
//! is not read into memory: it answers with its name and size only
//! ([`PickedStatus::TooLarge`]), so the app can tell the user.
//!
//! An embedding app can show a picker of its own instead: a
//! [`PickerBackend`] given to the core
//! ([`Core::set_picker`](crate::Core::set_picker), `EngineConfig::picker`)
//! answers every pick, and the platform's picker is never shown. Tests
//! answer picks the same way.
//!
//! Modules that bring images of their own to JS (a camera in an nshm)
//! return them as a [`PickedImage`], the shape `pickImages` resolves with.

use std::{future::Future, pin::Pin, time::SystemTime};

use crate::{
    ImageData,
    element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes},
    file_dialog::{FileFilter, OpenDialog},
    geometry::{DevicePixels, Percentage, Size},
};

/// At most this many files answer one pick, whatever the request or the
/// platform says.
pub const MAX_PICKED: u32 = 100;

/// A file picked with [`FilePickRequest`] larger than this many bytes is not
/// read, whatever the request says ([`PickedStatus::TooLarge`]): its bytes
/// would all have to fit in memory.
pub const MAX_PICKED_FILE_BYTES: u64 = 512 * 1024 * 1024;

/// The JPEG quality NSH encodes with when the app gives none.
pub const DEFAULT_QUALITY: Percentage = Percentage(0.9);

/// What the app asked a pick for, checked: what the platform's picker
/// shows and what it does with the picked images.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PickRequest {
    /// At most this many images (1 for a single pick), never more than
    /// [`MAX_PICKED`].
    pub limit: u32,
    /// Images whose longer side is longer than this are scaled down to it
    /// (and encoded again); `None` keeps their size.
    pub max_dimension: Option<DevicePixels>,
    /// The quality of the JPEGs NSH encodes, from 0 (smallest) to 1 (best);
    /// `None`: [`DEFAULT_QUALITY`], and JPEGs that need no other change
    /// stay as they are.
    pub quality: Option<Percentage>,
    /// Which formats the images come in.
    pub format: PickFormat,
}

impl Default for PickRequest {
    fn default() -> Self {
        Self {
            limit: 1,
            max_dimension: None,
            quality: None,
            format: PickFormat::Compatible,
        }
    }
}

/// Which formats picked images come in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickFormat {
    /// Formats every browser and server takes: JPEG, PNG, GIF and WebP
    /// stay as they are, anything else (HEIC, HEIF, TIFF, RAW) becomes a
    /// JPEG.
    #[default]
    Compatible,
    /// The format the image is stored in (HEIC stays HEIC), unless it has
    /// to be encoded again (scaled down, or a quality given).
    Current,
}

/// What a platform does with one picked image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// Its bytes as they are.
    Keep,
    /// Decoded (with its orientation applied), scaled to fit
    /// [`PickRequest::max_dimension`] and encoded as a PNG: an image that
    /// was a PNG.
    Png,
    /// Decoded (with its orientation applied), scaled to fit
    /// [`PickRequest::max_dimension`] and encoded as a JPEG of the
    /// request's quality.
    Jpeg,
}

impl PickRequest {
    /// A request for one image (`multiple: false`) or up to `limit` of them
    /// (0: as many as [`MAX_PICKED`]).
    pub fn new(multiple: bool, limit: u32) -> Self {
        let limit = match (multiple, limit) {
            (false, _) => 1,
            (true, 0) => MAX_PICKED,
            (true, n) => n.min(MAX_PICKED),
        };
        Self {
            limit,
            ..Self::default()
        }
    }

    /// Whether the user may pick several.
    pub fn multiple(&self) -> bool {
        self.limit > 1
    }

    /// The quality NSH encodes JPEGs with.
    pub fn jpeg_quality(&self) -> Percentage {
        Percentage(self.quality.unwrap_or(DEFAULT_QUALITY).0.clamp(0.0, 1.0))
    }

    /// What to do with an image of type `mime` whose pixels are `size`
    /// (with its orientation applied): keep it, or decode and encode it
    /// again.
    pub fn needs_encoding(&self, mime: &str, size: Size<DevicePixels>) -> Encoding {
        let mime = mime.to_ascii_lowercase();
        let png = mime == "image/png";
        let longer = size.width.0.max(size.height.0);
        let scale = self.max_dimension.is_some_and(|max| longer > max.0.max(1));
        let foreign = !matches!(
            mime.as_str(),
            "image/jpeg" | "image/png" | "image/gif" | "image/webp"
        );
        let convert = self.format == PickFormat::Compatible && foreign;
        let requality = self.quality.is_some() && mime == "image/jpeg";
        match () {
            _ if png && scale => Encoding::Png,
            _ if scale || convert || requality => Encoding::Jpeg,
            _ => Encoding::Keep,
        }
    }

    /// The size an image of `size` pixels is scaled to: fitting
    /// [`Self::max_dimension`], its aspect ratio kept.
    pub fn scaled_size(&self, size: Size<DevicePixels>) -> Size<DevicePixels> {
        let Some(max) = self.max_dimension else {
            return size;
        };
        let (w, h) = (size.width.0.max(1), size.height.0.max(1));
        let longer = w.max(h);
        let max = max.0.max(1);
        if longer <= max {
            return size;
        }
        let fit = |side: i32| ((side as f64 * max as f64 / longer as f64).round() as i32).max(1);
        Size::new(DevicePixels(fit(w)), DevicePixels(fit(h)))
    }
}

/// What the app asked a pick of files for, checked: what the platform's
/// picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FilePickRequest {
    /// At most this many files (1 for a single pick), never more than
    /// [`MAX_PICKED`].
    pub limit: u32,
    /// The file types offered, the first chosen; none: any file. iOS,
    /// Android and the web take one list of all their extensions. A filter
    /// is what the picker offers, not a promise: a system's picker may let
    /// other files through.
    pub filters: Vec<FileFilter>,
    /// The largest file read, in bytes: a larger one answers with its name
    /// and size only ([`PickedStatus::TooLarge`]). `None`:
    /// [`MAX_PICKED_FILE_BYTES`], which also caps a larger one.
    pub max_size: Option<u64>,
}

impl Default for FilePickRequest {
    fn default() -> Self {
        Self::new(false, 0)
    }
}

impl FilePickRequest {
    /// A request for one file (`multiple: false`) or up to `limit` of them
    /// (0: as many as [`MAX_PICKED`]), of any type.
    pub fn new(multiple: bool, limit: u32) -> Self {
        Self {
            limit: PickRequest::new(multiple, limit).limit,
            filters: Vec::new(),
            max_size: None,
        }
    }

    /// Reads files of at most `bytes` bytes; a larger one answers with its
    /// name and size only ([`PickedStatus::TooLarge`]).
    pub fn max_size(mut self, bytes: u64) -> Self {
        self.max_size = Some(bytes);
        self
    }

    /// The largest file read, in bytes: [`Self::max_size`], at most
    /// [`MAX_PICKED_FILE_BYTES`].
    pub fn size_limit(&self) -> u64 {
        self.max_size
            .map_or(MAX_PICKED_FILE_BYTES, |max| max.min(MAX_PICKED_FILE_BYTES))
    }

    /// Offers the file types of `filter`, after those given before.
    pub fn filter(mut self, filter: FileFilter) -> Self {
        self.filters.push(filter);
        self
    }

    /// Whether the user may pick several files.
    pub fn multiple(&self) -> bool {
        self.limit > 1
    }

    /// The open dialog that shows this request on a desktop.
    pub fn dialog(&self) -> OpenDialog {
        OpenDialog {
            multiple: self.multiple(),
            filters: self
                .filters
                .iter()
                .filter(|f| !f.extensions.is_empty())
                .cloned()
                .collect(),
            ..OpenDialog::default()
        }
    }
}

/// A pick the app asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    /// Images ([`Command::PickImages`](crate::Command::PickImages)).
    Images(PickRequest),
    /// Files of any type ([`Command::PickFiles`](crate::Command::PickFiles)).
    Files(FilePickRequest),
}

impl Pick {
    /// `files` in the form the app gets ([`finish`], [`finish_files`]).
    pub fn finish(&self, files: Vec<PickedFile>) -> Vec<PickedFile> {
        match self {
            Pick::Images(request) => finish(request, files),
            Pick::Files(request) => finish_files(request, files),
        }
    }
}

/// A file the user picked: what the app gets as a `File`.
#[derive(Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PickedFile {
    /// Its name, with an extension that matches [`Self::mime`]
    /// (`IMG_0042.jpg`).
    pub name: String,
    /// Its media type (`image/jpeg`).
    pub mime: String,
    /// Its bytes, shared with the `File` and with an `Image` showing it.
    pub data: ImageData,
    /// Its size in pixels, with its orientation applied (as it shows);
    /// zero when the platform does not say, then read from the bytes.
    pub size: Size<DevicePixels>,
    /// When it was last changed (`File.lastModified`); `None`: when the
    /// app gets it.
    pub last_modified: Option<SystemTime>,
    /// Its size in bytes: its bytes' length ([`Self::fill_in`]), or for a
    /// file not read, the size its system gave.
    pub len: u64,
    /// Whether its bytes were read.
    pub status: PickedStatus,
}

/// Whether a picked file's bytes were read ([`PickedFile::status`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PickedStatus {
    /// Its bytes are [`PickedFile::data`].
    #[default]
    Read,
    /// It is larger than the pick reads
    /// ([`FilePickRequest::size_limit`]): its bytes were not read, and only
    /// its name, type and size ([`PickedFile::len`]) answer.
    TooLarge,
    /// The selection exceeded the requested file count.
    OverLimit,
    /// The provider could not return the complete selection.
    Failed(&'static str),
}

impl std::fmt::Debug for PickedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PickedFile")
            .field("name", &self.name)
            .field("mime", &self.mime)
            .field("bytes", &self.data.len())
            .field("size", &self.size)
            .field("len", &self.len)
            .field("status", &self.status)
            .finish()
    }
}

impl PickedFile {
    /// The file `name` of type `mime` holding `data`, completed from the
    /// bytes ([`Self::fill_in`]).
    pub fn new(name: impl Into<String>, mime: impl Into<String>, data: ImageData) -> Self {
        let mut file = Self {
            name: name.into(),
            mime: mime.into(),
            data,
            ..Self::default()
        };
        file.fill_in();
        file
    }

    /// The file `name` of `len` bytes, too large to read
    /// ([`PickedStatus::TooLarge`]): no bytes, its type what its name says
    /// when `mime` is empty ([`finish_files`]).
    pub fn too_large(name: impl Into<String>, mime: impl Into<String>, len: u64) -> Self {
        Self {
            name: name.into(),
            mime: mime.into(),
            len,
            status: PickedStatus::TooLarge,
            ..Self::default()
        }
    }

    /// Completes what the platform left out: the sizes (in bytes, and an
    /// image's in pixels) from the bytes, the type from them or the name,
    /// and an extension matching the type. A file not read keeps the size
    /// its system gave.
    pub fn fill_in(&mut self) {
        if self.status == PickedStatus::Read {
            self.len = self.data.len() as u64;
        }
        if self.mime.is_empty() {
            self.mime = sniff(&self.data)
                .or_else(|| mime_for_name(&self.name))
                .unwrap_or("application/octet-stream")
                .into();
        }
        if self.size.width.0 <= 0 || self.size.height.0 <= 0 {
            self.size = image_size(&self.data).unwrap_or_default();
        }
        self.name = file_name(&self.name, &self.mime);
    }
}

/// The size in pixels the header of an image's bytes says (before any
/// orientation), `None` when they are no image it knows.
pub fn image_size(bytes: &[u8]) -> Option<Size<DevicePixels>> {
    let (width, height) = crate::image::header::blob_size(bytes)?;
    Some(Size::new(
        DevicePixels(width as i32),
        DevicePixels(height as i32),
    ))
}

/// The media type an image's bytes start with, if they are a format it
/// knows.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    crate::image::header::image_mime(bytes)
}

/// The media type a file's name says (its extension), if it is an image's.
pub fn mime_for_name(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

/// The extension a file of type `mime` has (`jpg`), if it is an image's.
pub fn extension(mime: &str) -> Option<&'static str> {
    Some(match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "image/heif" => "heif",
        "image/avif" => "avif",
        "image/tiff" => "tiff",
        "image/bmp" => "bmp",
        _ => return None,
    })
}

/// `name` with the extension of `mime` (`IMG_0042.HEIC` as a JPEG is
/// `IMG_0042.jpg`); a name without a stem becomes `image`.
pub fn file_name(name: &str, mime: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let Some(ext) = extension(mime) else {
        return if name.is_empty() {
            "file".into()
        } else {
            name.into()
        };
    };
    let stem = match name.rsplit_once('.') {
        Some((stem, old)) if mime_for_name(name).is_some() || old.len() <= 4 => stem,
        _ => name,
    };
    let stem = if stem.is_empty() { "image" } else { stem };
    if mime_for_name(name) == Some(mime) {
        return name.into();
    }
    format!("{stem}.{ext}")
}

/// An image for the app: its `File` and its size in pixels, as JS gets
/// each of `Picker.pickImages`' images. A module returning images of its
/// own (a photo taken) returns this, so apps handle them the same way.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct PickedImage {
    /// The image's file and its size ([`finish`] completes both).
    pub file: PickedFile,
}

impl PickedImage {
    /// `file` as an image for the app.
    pub fn new(file: PickedFile) -> Self {
        Self { file }
    }
}

impl JsValue for PickedImage {
    fn ts_type(types: &mut TsTypes) -> String {
        let size = Size::<DevicePixels>::ts_type(types);
        types.declare("PickedImage", |_| {
            format!(
                "/** An image the user picked (`Picker.pickImages`) or took. */\n\
                 export interface PickedImage {{\n\
                 \x20 /** The image's file: its name, type (`image/jpeg`), size in bytes and bytes. */\n\
                 \x20 file: File;\n\
                 \x20 /** Its size in pixels, as it shows (its orientation applied). */\n\
                 \x20 size: {size};\n\
                 }}"
            )
        })
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        Err(value.expected("no value: a picked image is only returned"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        let file = &self.file;
        let owned = JsOwned::new(host, host.new_object()?);
        let object = owned.get().raw();
        let js_file = host.new_file(&file.data, &file.mime, &file.name, file.last_modified)?;
        host.set_field(object, "file", js_file)?;
        host.set_field(object, "size", file.size.to_js(host)?.into_raw())?;
        Ok(owned)
    }
}

/// The files a pick resolves with, as the core hands them to the app.
pub type PickFuture = Pin<Box<dyn Future<Output = Vec<PickedFile>> + Send>>;

/// Answers the app's picks in place of the platform's picker: an embedding
/// app's own picker, or a test's files.
pub trait PickerBackend: Send + Sync {
    /// The files the user picked for `request` (none when cancelled). The
    /// future may finish on any thread; the core truncates what goes past
    /// the request's limit and fills in sizes and types the files lack
    /// ([`PickedFile::fill_in`]).
    fn pick_images(&self, request: PickRequest) -> PickFuture;

    /// The files the user picked for `request` (none when cancelled); the
    /// core truncates what goes past the request's limit. A backend that
    /// picks no files cancels: the platform's picker is still not shown.
    fn pick_files(&self, request: FilePickRequest) -> PickFuture {
        let _ = request;
        Box::pin(std::future::ready(Vec::new()))
    }
}

/// One picked image as a platform's codec reads it, for [`prepare_image`]:
/// the platform decodes and encodes, the core decides what to do with it.
/// Made by the backends that encode (Android, iOS, macOS, Windows), no API of
/// apps': hidden from the docs, so it stays out of what NSH keeps compatible.
#[doc(hidden)]
pub trait PickedSource: Sized {
    /// Its media type (`image/heic`).
    fn mime(&self) -> &str;

    /// Its pixel size with its orientation applied, of the image the
    /// platform shows of it; empty when the platform cannot tell.
    fn size(&self) -> Size<DevicePixels>;

    /// Its bytes as they are.
    fn into_bytes(self) -> Option<ImageData>;

    /// The image decoded with its orientation applied, scaled to `target`
    /// and encoded as a PNG (`png`) or a JPEG of `quality`: the encoded
    /// bytes and their pixel size. `None` when it cannot be.
    fn encode(
        self,
        png: bool,
        target: Size<DevicePixels>,
        quality: Percentage,
    ) -> Option<(Vec<u8>, Size<DevicePixels>)>;
}

/// `source`, an image named `name`, prepared as `request` says
/// ([`PickRequest::needs_encoding`]): its bytes as they are, or decoded,
/// scaled to [`PickRequest::scaled_size`] and encoded again as a PNG or a
/// JPEG of [`PickRequest::jpeg_quality`]. One whose size the platform
/// cannot tell stays as it is. `None` when it cannot be encoded. The flow
/// every backend that encodes shares (Android, iOS, macOS, Windows), no API of
/// apps': hidden from the docs, so it stays out of what NSH keeps
/// compatible.
#[doc(hidden)]
pub fn prepare_image(
    source: impl PickedSource,
    name: &str,
    request: &PickRequest,
) -> Option<PickedFile> {
    let size = source.size();
    let encoding = if size.width.0 <= 0 || size.height.0 <= 0 {
        Encoding::Keep
    } else {
        request.needs_encoding(source.mime(), size)
    };
    let (mime, data, size) = match encoding {
        Encoding::Keep => {
            let mime = source.mime().to_owned();
            (mime, source.into_bytes()?, size)
        }
        Encoding::Png | Encoding::Jpeg => {
            let png = encoding == Encoding::Png;
            let target = request.scaled_size(size);
            let (bytes, size) = source.encode(png, target, request.jpeg_quality())?;
            let mime = if png { "image/png" } else { "image/jpeg" };
            (mime.to_owned(), ImageData::new(bytes), size)
        }
    };
    let mut file = PickedFile::new(name, mime, data);
    if size.width.0 > 0 && size.height.0 > 0 {
        file.size = size;
    }
    Some(file)
}

/// Puts `files` in the form the app gets: at most `request.limit`, each
/// completed ([`PickedFile::fill_in`]).
pub fn finish(request: &PickRequest, mut files: Vec<PickedFile>) -> Vec<PickedFile> {
    files.truncate(request.limit.max(1) as usize);
    for file in &mut files {
        file.fill_in();
    }
    files
}

/// Puts `files` of a pick of files in the form the app gets: at most
/// `request.limit`, their names without folders and as the user knows them,
/// each with a type ([`mime_for_file`]) and its size; one read whose bytes
/// are more than the request reads ([`FilePickRequest::size_limit`]: a
/// platform that could not tell its size before) keeps only its name and
/// size ([`PickedStatus::TooLarge`]).
pub fn finish_files(request: &FilePickRequest, mut files: Vec<PickedFile>) -> Vec<PickedFile> {
    files.truncate(request.limit.max(1) as usize);
    let limit = request.size_limit();
    for file in &mut files {
        if file.status == PickedStatus::Read {
            file.len = file.data.len() as u64;
            if file.len > limit {
                log::warn!(
                    "the picked {} is not read: larger than {limit} bytes",
                    file.name
                );
                file.status = PickedStatus::TooLarge;
                file.data = ImageData::default();
            }
        }
        if let Some(name) = file.name.rsplit(['/', '\\']).next() {
            file.name = name.to_owned();
        }
        if file.name.is_empty() {
            file.name = "file".into();
        }
        if file.mime.is_empty() {
            file.mime = mime_for_file(&file.name, &file.data).into();
        }
    }
    files
}

/// The media type of a file of any type: what its bytes say when they are
/// an image, else what its name says, else `application/octet-stream`.
pub fn mime_for_file(name: &str, bytes: &[u8]) -> &'static str {
    sniff(bytes)
        .or_else(|| mime_for_name(name))
        .or_else(|| {
            let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
            Some(match ext.as_str() {
                "pdf" => "application/pdf",
                "txt" | "log" => "text/plain",
                "md" | "markdown" => "text/markdown",
                "csv" => "text/csv",
                "html" | "htm" => "text/html",
                "css" => "text/css",
                "js" | "mjs" => "text/javascript",
                "json" => "application/json",
                "xml" => "application/xml",
                "svg" => "image/svg+xml",
                "zip" => "application/zip",
                "gz" => "application/gzip",
                "tar" => "application/x-tar",
                "7z" => "application/x-7z-compressed",
                "doc" => "application/msword",
                "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "xls" => "application/vnd.ms-excel",
                "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "ppt" => "application/vnd.ms-powerpoint",
                "pptx" => {
                    "application/vnd.openxmlformats-officedocument.presentationml.presentation"
                }
                "mp3" => "audio/mpeg",
                "m4a" => "audio/mp4",
                "wav" => "audio/wav",
                "ogg" => "audio/ogg",
                "flac" => "audio/flac",
                "mp4" | "m4v" => "video/mp4",
                "mov" => "video/quicktime",
                "webm" => "video/webm",
                _ => return None,
            })
        })
        .unwrap_or("application/octet-stream")
}

/// The extensions a desktop open dialog offers for `request` whose
/// backend reads files as they are ([`read_files`]): with
/// [`PickFormat::Compatible`], only the formats browsers show.
pub fn dialog_extensions(request: &PickRequest) -> &'static [&'static str] {
    match request.format {
        PickFormat::Compatible => &["jpg", "jpeg", "jpe", "png", "gif", "webp"],
        PickFormat::Current => &[
            "jpg", "jpeg", "jpe", "png", "gif", "webp", "heic", "heif", "avif", "tif", "tiff",
            "bmp",
        ],
    }
}

/// The files at `paths`, read as they are (the backends without an image
/// encoder: Linux, GPUI), at most the request's limit; those that
/// cannot be read are left out.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_files(paths: &[std::path::PathBuf], request: &PickRequest) -> Vec<PickedFile> {
    paths
        .iter()
        .take(request.limit.max(1) as usize)
        .filter_map(|path| {
            let bytes = std::fs::read(path).ok()?;
            let name = path.file_name()?.to_string_lossy().into_owned();
            let mime = sniff(&bytes)
                .or_else(|| mime_for_name(&name))
                .unwrap_or_default();
            let mut file = PickedFile::new(name, mime, ImageData::new(bytes));
            file.last_modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
            Some(file)
        })
        .collect()
}

/// The files at `paths` for a pick of files, read as they are, at most the
/// request's limit; those that cannot be read are left out and logged, and
/// those larger than the request reads ([`FilePickRequest::size_limit`])
/// are not read: they answer with their names and sizes
/// ([`PickedStatus::TooLarge`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_picked_files(
    paths: &[std::path::PathBuf],
    request: &FilePickRequest,
) -> Vec<PickedFile> {
    read_paths(paths, request, request.size_limit())
}

#[cfg(not(target_arch = "wasm32"))]
fn read_paths(
    paths: &[std::path::PathBuf],
    request: &FilePickRequest,
    max_bytes: u64,
) -> Vec<PickedFile> {
    let files = paths
        .iter()
        .take(request.limit.max(1) as usize)
        .filter_map(|path| {
            let path = path.as_path();
            let metadata = std::fs::metadata(path)
                .inspect_err(|e| log::warn!("cannot read the picked {}: {e}", path.display()))
                .ok()?;
            let name = path.file_name()?.to_string_lossy().into_owned();
            if metadata.len() > max_bytes {
                log::warn!(
                    "the picked {} is not read: larger than {max_bytes} bytes",
                    path.display()
                );
                let mut file = PickedFile::too_large(name, "", metadata.len());
                file.last_modified = metadata.modified().ok();
                return Some(file);
            }
            let bytes = std::fs::read(path)
                .inspect_err(|e| log::warn!("cannot read the picked {}: {e}", path.display()))
                .ok()?;
            Some(PickedFile {
                name,
                data: ImageData::new(bytes),
                last_modified: metadata.modified().ok(),
                ..PickedFile::default()
            })
        })
        .collect();
    finish_files(request, files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(w: i32, h: i32) -> Size<DevicePixels> {
        Size::new(DevicePixels(w), DevicePixels(h))
    }

    #[test]
    fn limits() {
        assert_eq!(PickRequest::new(false, 5).limit, 1);
        assert_eq!(PickRequest::new(true, 0).limit, MAX_PICKED);
        assert_eq!(PickRequest::new(true, 3).limit, 3);
        assert_eq!(PickRequest::new(true, 1000).limit, MAX_PICKED);
        assert!(!PickRequest::new(true, 1).multiple());
    }

    #[test]
    fn encodings() {
        let mut r = PickRequest::default();
        assert_eq!(
            r.needs_encoding("image/jpeg", px(4000, 3000)),
            Encoding::Keep
        );
        assert_eq!(r.needs_encoding("image/heic", px(400, 300)), Encoding::Jpeg);
        assert_eq!(r.needs_encoding("image/gif", px(400, 300)), Encoding::Keep);
        r.format = PickFormat::Current;
        assert_eq!(r.needs_encoding("image/heic", px(400, 300)), Encoding::Keep);
        r.max_dimension = Some(DevicePixels(1000));
        assert_eq!(
            r.needs_encoding("image/heic", px(4000, 3000)),
            Encoding::Jpeg
        );
        assert_eq!(r.needs_encoding("image/png", px(4000, 3000)), Encoding::Png);
        assert_eq!(r.needs_encoding("image/png", px(400, 300)), Encoding::Keep);
        r.quality = Some(Percentage(0.5));
        assert_eq!(r.needs_encoding("image/jpeg", px(400, 300)), Encoding::Jpeg);
        assert_eq!(r.scaled_size(px(4000, 3000)), px(1000, 750));
        assert_eq!(r.scaled_size(px(300, 4000)), px(75, 1000));
        assert_eq!(r.scaled_size(px(400, 300)), px(400, 300));
    }

    /// What [`Fake`] was asked to encode: PNG or not, the size, the quality.
    type Asked = Option<(bool, Size<DevicePixels>, f32)>;

    /// A codec that encodes nothing: it says what it was asked.
    struct Fake {
        mime: &'static str,
        size: Size<DevicePixels>,
        asked: std::rc::Rc<std::cell::Cell<Asked>>,
    }

    impl PickedSource for Fake {
        fn mime(&self) -> &str {
            self.mime
        }

        fn size(&self) -> Size<DevicePixels> {
            self.size
        }

        fn into_bytes(self) -> Option<ImageData> {
            Some(ImageData::new(b"original".to_vec()))
        }

        fn encode(
            self,
            png: bool,
            target: Size<DevicePixels>,
            quality: Percentage,
        ) -> Option<(Vec<u8>, Size<DevicePixels>)> {
            self.asked.set(Some((png, target, quality.0)));
            Some((b"encoded".to_vec(), target))
        }
    }

    fn prepared(
        mime: &'static str,
        size: Size<DevicePixels>,
        request: &PickRequest,
    ) -> (PickedFile, Asked) {
        let asked = std::rc::Rc::default();
        let source = Fake {
            mime,
            size,
            asked: std::rc::Rc::clone(&asked),
        };
        let file = prepare_image(source, "IMG_1.HEIC", request).expect("prepared");
        (file, asked.get())
    }

    #[test]
    fn prepared_images_keep_or_encode_as_the_request_says() {
        let mut r = PickRequest::default();
        // Compatible: a HEIC becomes a JPEG of its size and the default
        // quality.
        let (file, asked) = prepared("image/heic", px(400, 300), &r);
        assert_eq!(asked, Some((false, px(400, 300), DEFAULT_QUALITY.0)));
        assert_eq!(
            (file.name.as_str(), file.mime.as_str()),
            ("IMG_1.jpg", "image/jpeg")
        );
        assert_eq!(&file.data[..], b"encoded");
        assert_eq!(file.size, px(400, 300));
        // Its own format at its size: as it is, its size the codec's.
        r.format = PickFormat::Current;
        let (file, asked) = prepared("image/heic", px(400, 300), &r);
        assert_eq!(asked, None);
        assert_eq!(
            (file.name.as_str(), file.mime.as_str()),
            ("IMG_1.HEIC", "image/heic")
        );
        assert_eq!(&file.data[..], b"original");
        assert_eq!(file.size, px(400, 300));
        // A large PNG is scaled and stays a PNG.
        r.max_dimension = Some(DevicePixels(100));
        r.quality = Some(Percentage(0.5));
        let (file, asked) = prepared("image/png", px(400, 300), &r);
        assert_eq!(asked, Some((true, px(100, 75), 0.5)));
        assert_eq!(file.mime, "image/png");
        assert_eq!(file.size, px(100, 75));
        // One whose size the platform cannot tell stays as it is.
        r.format = PickFormat::Compatible;
        let (file, asked) = prepared("image/heic", px(0, 0), &r);
        assert_eq!(asked, None);
        assert_eq!(&file.data[..], b"original");
    }

    #[test]
    fn names() {
        assert_eq!(file_name("IMG_0042.HEIC", "image/jpeg"), "IMG_0042.jpg");
        assert_eq!(file_name("IMG_0042", "image/jpeg"), "IMG_0042.jpg");
        assert_eq!(file_name("a.jpeg", "image/jpeg"), "a.jpeg");
        assert_eq!(file_name("/tmp/x/shot.png", "image/png"), "shot.png");
        assert_eq!(file_name("", "image/png"), "image.png");
        assert_eq!(file_name("v1.2 draft", "image/png"), "v1.2 draft.png");
    }

    #[test]
    fn fill_in_reads_the_bytes() {
        // A 1×1 PNG.
        let png = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
            0, 0, 3, 0, 0, 0, 2, 8, 6, 0, 0, 0,
        ];
        let file = PickedFile::new("pic", "", ImageData::new(png));
        assert_eq!(file.mime, "image/png");
        assert_eq!(file.name, "pic.png");
        assert_eq!(file.size, px(3, 2));
    }

    #[test]
    fn a_file_with_bytes_says_their_length() {
        // Built from its bytes, as a drop on the web delivers it.
        let file = PickedFile::new("a.txt", "text/plain", ImageData::new(b"hello".to_vec()));
        assert_eq!(file.len, 5);
        // Built by a picker backend field by field, and completed by a pick.
        let backend = PickedFile {
            data: ImageData::new(b"hello".to_vec()),
            ..PickedFile::default()
        };
        let picked = finish(&PickRequest::default(), vec![backend]);
        assert_eq!(picked[0].len, 5);
        // One not read has no bytes: it keeps the size its system gave.
        let mut unread = PickedFile::too_large("film.mov", "", 1 << 40);
        unread.fill_in();
        assert_eq!(unread.len, 1 << 40);
    }

    #[test]
    fn a_backend_without_file_picks_cancels_them() {
        struct Images;
        impl PickerBackend for Images {
            fn pick_images(&self, _: PickRequest) -> PickFuture {
                unreachable!()
            }
        }
        let picked = Images.pick_files(FilePickRequest::default());
        let mut picked = std::pin::pin!(picked);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert_eq!(
            picked.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Vec::new())
        );
    }

    #[test]
    fn file_requests() {
        assert_eq!(FilePickRequest::default().limit, 1);
        assert_eq!(FilePickRequest::new(true, 0).limit, MAX_PICKED);
        let request = FilePickRequest::new(true, 2).filter(FileFilter::new("Docs", ["pdf", ".MD"]));
        assert!(request.multiple());
        let dialog = request.dialog();
        assert!(dialog.multiple && dialog.kind == crate::file_dialog::OpenDialogKind::Files);
        assert_eq!(dialog.filters[0].extensions, ["pdf", "md"]);
        assert!(FilePickRequest::new(false, 0).dialog().filters.is_empty());
    }

    #[test]
    fn types_of_files() {
        assert_eq!(mime_for_file("a.PDF", b"%PDF"), "application/pdf");
        assert_eq!(
            mime_for_file("a", b"\xff\xd8\xff\xe0\0\0\0\0\0\0\0\0"),
            "image/jpeg"
        );
        assert_eq!(mime_for_file("a.bin", b"x"), "application/octet-stream");
    }

    #[test]
    fn picked_files_keep_their_names_and_bytes() {
        let dir = std::env::temp_dir().join(format!("nsh-picked-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A PNG's bytes under another name, a type no image has and a file
        // past the limit.
        let png = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        let paths: Vec<_> = [
            ("shot.dat", &png[..]),
            ("report.pdf", b"%PDF-1.7"),
            ("big.bin", &[0; 32]),
        ]
        .into_iter()
        .map(|(name, bytes)| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        })
        .collect();
        let missing = dir.join("missing.txt");
        let request = FilePickRequest::new(true, 0);
        let files = read_paths(&[&paths[..], &[missing]].concat(), &request, 16);
        let one = read_paths(&paths, &FilePickRequest::default(), 16);
        std::fs::remove_dir_all(&dir).unwrap();
        let got: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.name.as_str(),
                    f.mime.as_str(),
                    f.data.len(),
                    f.len,
                    f.status,
                )
            })
            .collect();
        // The file past the limit answers with its name and size, unread.
        assert_eq!(
            got,
            [
                ("shot.dat", "image/png", 12, 12, PickedStatus::Read),
                ("report.pdf", "application/pdf", 8, 8, PickedStatus::Read),
                (
                    "big.bin",
                    "application/octet-stream",
                    0,
                    32,
                    PickedStatus::TooLarge
                ),
            ]
        );
        assert!(files[0].last_modified.is_some());
        assert!(files[2].last_modified.is_some());
        assert_eq!(one.len(), 1);
    }

    /// A directory of its own for test `name`, removed when dropped.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("nsh-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn files_past_the_apps_limit_answer_with_their_name_and_size_only() {
        let dir = TempDir::new("picked-limit");
        let small = dir.0.join("notes.txt");
        let video = dir.0.join("clip.mp4");
        std::fs::write(&small, b"hello").unwrap();
        std::fs::write(&video, [0; 64]).unwrap();
        let request = FilePickRequest::new(true, 0).max_size(16);
        assert_eq!(request.size_limit(), 16);
        let files = read_picked_files(&[small, video], &request);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].status, PickedStatus::Read);
        assert_eq!((files[0].data.len(), files[0].len), (5, 5));
        let video = &files[1];
        assert_eq!(video.status, PickedStatus::TooLarge);
        assert_eq!(video.name, "clip.mp4");
        assert_eq!(video.mime, "video/mp4", "the type its name says");
        assert_eq!((video.data.len(), video.len), (0, 64));
        // A limit past NSH's own is NSH's.
        let request = FilePickRequest::default().max_size(u64::MAX);
        assert_eq!(request.size_limit(), MAX_PICKED_FILE_BYTES);
    }

    #[test]
    fn files_past_nshs_limit_answer_with_their_name_and_size_only() {
        let dir = TempDir::new("picked-huge");
        // A sparse file: its size without its bytes on disk.
        let path = dir.0.join("huge.bin");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_PICKED_FILE_BYTES + 1).unwrap();
        drop(file);
        let request = FilePickRequest::default();
        assert_eq!(request.size_limit(), MAX_PICKED_FILE_BYTES);
        let files = read_picked_files(&[path], &request);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].status, PickedStatus::TooLarge);
        assert_eq!(files[0].name, "huge.bin");
        assert_eq!(files[0].len, MAX_PICKED_FILE_BYTES + 1);
        assert!(files[0].data.is_empty());
    }

    #[test]
    fn files_read_past_the_limit_keep_only_their_name_and_size() {
        // What a platform that could not tell the size first read, or a
        // picker backend gave.
        let request = FilePickRequest::new(true, 0).max_size(4);
        let file = |name: &str, bytes: &[u8]| PickedFile {
            name: name.into(),
            data: ImageData::new(bytes.to_vec()),
            ..PickedFile::default()
        };
        let unread = PickedFile::too_large("film.mov", "", 1 << 40);
        let files = finish_files(
            &request,
            vec![file("a.txt", b"abcd"), file("b.txt", b"abcde"), unread],
        );
        let got: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.name.as_str(),
                    f.mime.as_str(),
                    f.data.len(),
                    f.len,
                    f.status,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("a.txt", "text/plain", 4, 4, PickedStatus::Read),
                ("b.txt", "text/plain", 0, 5, PickedStatus::TooLarge),
                (
                    "film.mov",
                    "video/quicktime",
                    0,
                    1 << 40,
                    PickedStatus::TooLarge
                ),
            ]
        );
    }

    #[test]
    fn finished_files_drop_folders_from_names() {
        let request = FilePickRequest::new(false, 0);
        let file = PickedFile {
            name: "/tmp/x/notes".into(),
            data: ImageData::new(b"hello".to_vec()),
            ..PickedFile::default()
        };
        let files = finish_files(&request, vec![file.clone(), file]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "notes");
        assert_eq!(files[0].mime, "application/octet-stream");
    }
}
