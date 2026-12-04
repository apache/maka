/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

use super::{ClipboardEntry, HistoryChange, MAX_CLIPBOARD_TEXT, STANDARD};
use base64::Engine;
use clipboard_win::{Clipboard, formats, is_format_avail, raw};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, codecs::bmp::BmpDecoder};
use std::{io::Cursor, path::Path};

const MAX_BINARY: usize = 16 * 1024 * 1024;
const MAX_PIXELS_BYTES: usize = 64 * 1024 * 1024;
const MAX_SIDE: u32 = 16_384;
const TEXT: &str = "public.utf8-plain-text";
const FILES: &str = "public.file-url";
const PNG: &str = "public.png";
const PDF: &str = "com.adobe.pdf";
const ENCODED: &[(&str, &str)] = &[
    (PDF, "Portable Document Format"),
    (PDF, "application/pdf"),
    (PNG, "PNG"),
    (PNG, "image/png"),
    ("public.jpeg", "JFIF"),
    ("public.jpeg", "image/jpeg"),
    ("com.compuserve.gif", "GIF"),
    ("org.webmproject.webp", "image/webp"),
];

fn registered(name: &str) -> Result<u32, String> {
    raw::register_format(name)
        .map(|id| id.get())
        .ok_or_else(|| format!("Could not register clipboard format {name}."))
}

fn private() -> Result<bool, String> {
    for name in [
        "ExcludeClipboardContentFromMonitorProcessing",
        "Clipboard Viewer Ignore",
    ] {
        if is_format_avail(registered(name)?) {
            return Ok(true);
        }
    }
    let flag = registered("CanIncludeInClipboardHistory")?;
    let mut value = [0; 4];
    Ok(is_format_avail(flag)
        && !(raw::get(flag, &mut value) == Ok(4) && u32::from_le_bytes(value) == 1))
}

fn fits(format: u32, limit: usize) -> bool {
    raw::size(format).is_some_and(|size| size.get() <= limit)
}

enum Copy {
    Text(String),
    Files(Vec<String>),
    Encoded(&'static str, Vec<u8>),
    Dib(Vec<u8>),
}

fn snapshot() -> Result<Option<Copy>, String> {
    if private()? {
        return Ok(None);
    }
    if is_format_avail(formats::CF_HDROP) {
        if !fits(formats::CF_HDROP, 1024 * 1024) {
            return Ok(None);
        }
        let mut paths = Vec::new();
        raw::get_file_list(&mut paths).map_err(|error| error.to_string())?;
        return Ok((!paths.is_empty()).then_some(Copy::Files(paths)));
    }
    for &(kind, name) in ENCODED {
        let format = registered(name)?;
        if is_format_avail(format) && fits(format, MAX_BINARY) {
            let mut bytes = Vec::new();
            raw::get_vec(format, &mut bytes).map_err(|error| error.to_string())?;
            return Ok(Some(Copy::Encoded(kind, bytes)));
        }
    }
    for format in [formats::CF_DIB, formats::CF_DIBV5] {
        if is_format_avail(format) && fits(format, MAX_PIXELS_BYTES) {
            let mut bytes = Vec::new();
            raw::get_vec(format, &mut bytes).map_err(|error| error.to_string())?;
            return Ok(Some(Copy::Dib(bytes)));
        }
    }
    if is_format_avail(formats::CF_UNICODETEXT)
        && fits(formats::CF_UNICODETEXT, (MAX_CLIPBOARD_TEXT + 1) * 2 + 16)
    {
        let text: String =
            clipboard_win::get(formats::Unicode).map_err(|error| error.to_string())?;
        return Ok(
            (text.len() <= MAX_CLIPBOARD_TEXT && !text.trim().is_empty())
                .then_some(Copy::Text(text)),
        );
    }
    Ok(None)
}

fn encode(image: &DynamicImage, format: ImageFormat) -> image::ImageResult<Vec<u8>> {
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, format)?;
    Ok(bytes.into_inner())
}

fn bounded(mut decoder: impl ImageDecoder) -> Option<DynamicImage> {
    let (width, height) = decoder.dimensions();
    if !(1..=MAX_SIDE).contains(&width)
        || !(1..=MAX_SIDE).contains(&height)
        || u64::from(width) * u64::from(height) > (MAX_PIXELS_BYTES / 4) as u64
        || decoder.total_bytes() > MAX_PIXELS_BYTES as u64
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(image)
}

fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_PIXELS_BYTES as u64);
    reader.limits(limits);
    bounded(reader.into_decoder().ok()?)
}

fn file_picture(files: &[String]) -> Option<DynamicImage> {
    use std::io::Read;

    let [file] = files else { return None };
    let path = Path::new(file);
    let ext = path.extension()?.to_str()?;
    if !["png", "jpg", "jpeg", "webp", "gif", "bmp"]
        .iter()
        .any(|e| ext.eq_ignore_ascii_case(e))
    {
        return None;
    }
    let file = open_local_file(path)?;
    let size = file.metadata().ok()?.len();
    if size > MAX_BINARY as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_BINARY as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_BINARY {
        return None;
    }
    decode(&bytes)
}

use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
};

const REQUIRES_RECALL: u32 = FILE_ATTRIBUTE_OFFLINE.0
    | FILE_ATTRIBUTE_RECALL_ON_OPEN.0
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0;

fn local_attributes(info: FILE_ATTRIBUTE_TAG_INFO) -> bool {
    use windows::Win32::System::SystemServices::{IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_MASK};
    info.FileAttributes & REQUIRES_RECALL == 0
        && (info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
            || info.ReparseTag & !IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD)
}

fn open_local_file(path: &Path) -> Option<std::fs::File> {
    use std::{
        fs::OpenOptions,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        path::{Component, PathBuf, Prefix},
    };
    use windows::{
        Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{
                FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
                FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_TYPE_DISK,
                FileAttributeTagInfo, GetDriveTypeW, GetFileAttributesW,
                GetFileInformationByHandleEx, GetFileType,
            },
            System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
        },
        core::PCWSTR,
    };

    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return None;
    };
    if parts.next()? != Component::RootDir {
        return None;
    }
    let root = [letter.into(), b':'.into(), b'\\'.into(), 0];
    // SAFETY: root is a NUL-terminated drive root, never a UNC or device path.
    if !matches!(
        unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return None;
    }

    let flags = FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_OPEN_NO_RECALL.0;
    let mut current = PathBuf::from(format!(r"\\?\{}:\", char::from(letter)));
    let mut directories = Vec::new();
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return None;
        };
        if name.to_str()?.contains([':', '\0']) {
            return None; // No alternate data streams.
        }
        current.push(name);
        // Query attributes without opening the content stream of a cloud placeholder.
        let name = windows::core::HSTRING::from(current.as_os_str());
        // SAFETY: name is NUL-terminated and lives through the call.
        if unsafe { GetFileAttributesW(&name) } & REQUIRES_RECALL != 0 {
            return None; // Includes INVALID_FILE_ATTRIBUTES (all bits set).
        }
        let directory = parts.peek().is_some();
        let mut options = OpenOptions::new();
        let shared = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0;
        if directory {
            options
                .access_mode(FILE_TRAVERSE.0 | FILE_READ_ATTRIBUTES.0)
                .share_mode(shared)
                .custom_flags(flags | FILE_FLAG_BACKUP_SEMANTICS.0);
        } else {
            options
                .read(true)
                .share_mode(shared | FILE_SHARE_DELETE.0)
                .custom_flags(flags);
        }
        let handle = options.open(&current).ok()?;
        let raw = HANDLE(handle.as_raw_handle());
        let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
        // SAFETY: raw is borrowed from the live file; info matches the class and buffer size.
        unsafe {
            if !directory && GetFileType(raw) != FILE_TYPE_DISK {
                return None;
            }
            GetFileInformationByHandleEx(
                raw,
                FileAttributeTagInfo,
                (&raw mut info).cast(),
                size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
            .ok()?;
        }
        if !local_attributes(info)
            || directory != (info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0)
        {
            return None;
        }
        if !directory {
            return Some(handle);
        }
        // Pin parents against replacement/redirection until we have the file handle.
        directories.push(handle);
    }
    None
}

fn entry(copy: Copy) -> Option<ClipboardEntry> {
    let mut paths = Vec::new();
    let mut picture = None;
    let (format, data) = match copy {
        Copy::Text(text) => (TEXT, text),
        Copy::Files(files) => {
            picture = file_picture(&files);
            paths = files;
            (FILES, String::new())
        }
        Copy::Encoded(kind, bytes) => {
            if kind != PDF {
                picture = decode(&bytes);
            }
            (kind, STANDARD.encode(bytes))
        }
        Copy::Dib(bytes) => {
            let image = bounded(BmpDecoder::new_without_file_header(Cursor::new(bytes)).ok()?)?;
            let png = encode(&image, ImageFormat::Png).ok()?;
            if png.len() > MAX_BINARY {
                return None;
            }
            picture = Some(image);
            (PNG, STANDARD.encode(png))
        }
    };
    let dimensions = picture
        .as_ref()
        .map(|image| format!("{} × {}", image.width(), image.height()));
    let fit = |image: DynamicImage, side| {
        if image.width().max(image.height()) <= side {
            image
        } else {
            image.thumbnail(side, side)
        }
    };
    let url = |image: &DynamicImage| {
        Some(format!(
            "data:image/png;base64,{}",
            STANDARD.encode(encode(image, ImageFormat::Png).ok()?)
        ))
    };
    let picture = picture.map(|image| fit(image, 640));
    let preview = picture.as_ref().and_then(url);
    let thumbnail = picture.and_then(|image| url(&fit(image, 40)));
    Some(ClipboardEntry {
        format: format.into(),
        data,
        paths,
        thumbnail,
        preview,
        dimensions,
    })
}

pub(super) fn read(seen: Option<f64>) -> Result<HistoryChange, String> {
    let sequence = || raw::seq_num().map_or(0.0, |value| f64::from(value.get()));
    let change = sequence();
    let empty = |change| HistoryChange {
        change,
        entry: None,
    };
    let Some(previous) = seen else {
        return Ok(empty(change));
    };
    if previous == change {
        return Ok(empty(change));
    }
    let Ok(board) = Clipboard::new() else {
        return Ok(empty(previous));
    };
    let copy = snapshot()?;
    let change = sequence();
    drop(board);
    Ok(HistoryChange {
        change,
        entry: copy.and_then(entry),
    })
}

pub(super) fn write(entry: ClipboardEntry) -> Result<(), String> {
    let open = || Clipboard::new_attempts(10).map_err(|error| format!("Open clipboard: {error}"));
    match entry.format.as_str() {
        TEXT if entry.data.len() <= MAX_CLIPBOARD_TEXT && !entry.data.contains('\0') => {
            let _board = open()?;
            raw::set_string(&entry.data)
        }
        FILES => {
            if entry.paths.is_empty()
                || entry
                    .paths
                    .iter()
                    .any(|path| !Path::new(path).is_absolute() || !Path::new(path).exists())
            {
                return Err("A copied file is no longer available.".into());
            }
            let _board = open()?;
            raw::set_file_list_with(&entry.paths, clipboard_win::options::DoClear)
        }
        kind if ENCODED.iter().any(|&(format, _)| format == kind) => {
            if entry.data.len() > MAX_BINARY.div_ceil(3) * 4 {
                return Err("Clipboard item is too large.".into());
            }
            let bytes = STANDARD
                .decode(entry.data)
                .map_err(|error| error.to_string())?;
            if bytes.is_empty() || bytes.len() > MAX_BINARY {
                return Err("Invalid clipboard item size.".into());
            }
            let bmp = (kind != PDF)
                .then(|| decode(&bytes))
                .flatten()
                .and_then(|image| encode(&image, ImageFormat::Bmp).ok());
            let formats = ENCODED
                .iter()
                .filter(|&&(format, _)| format == kind)
                .map(|&(_, name)| registered(name))
                .collect::<Result<Vec<_>, _>>()?;
            let _board = open()?;
            raw::set(formats[0], &bytes).map_err(|error| error.to_string())?;
            for &alias in &formats[1..] {
                raw::set_without_clear(alias, &bytes).map_err(|error| error.to_string())?;
            }
            if let Some(bmp) = bmp {
                raw::set_without_clear(formats::CF_DIB, &bmp[14..])
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        }
        _ => return Err("Unsupported clipboard item.".into()),
    }
    .map_err(|error| format!("Restore clipboard: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CreateDesktopW, CreateWindowStationW, SetProcessWindowStation, SetThreadDesktop,
    };

    #[test]
    fn single_image_file_keeps_paths_and_adds_bounded_previews() {
        let temp = tempfile::tempdir().unwrap();
        for ext in ["PNG", "JPG", "JPEG", "GIF", "WEBP", "BMP"] {
            let path = temp.path().join(format!("picture.{ext}"));
            DynamicImage::new_rgb8(800, 400).save(&path).unwrap();
            let paths = vec![path.to_str().unwrap().to_owned()];
            let item = entry(Copy::Files(paths.clone())).unwrap();
            assert_eq!(item.format, FILES);
            assert_eq!(item.paths, paths);
            assert!(item.data.is_empty());
            assert_eq!(item.dimensions.as_deref(), Some("800 × 400"));
            for (url, side) in [(item.thumbnail, 40), (item.preview, 640)] {
                let url = url.unwrap();
                let bytes = STANDARD
                    .decode(url.strip_prefix("data:image/png;base64,").unwrap())
                    .unwrap();
                let image = image::load_from_memory_with_format(&bytes, ImageFormat::Png).unwrap();
                assert_eq!((image.width(), image.height()), (side, side / 2));
            }
        }
    }

    #[test]
    fn jpeg_preview_respects_exif_orientation() {
        use image::{ImageEncoder, codecs::jpeg::JpegEncoder};
        let mut bytes = Vec::new();
        let mut encoder = JpegEncoder::new(&mut bytes);
        // Little-endian TIFF with one SHORT entry: Orientation (0x0112) = 6.
        encoder
            .set_exif_metadata(vec![
                b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 1, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0,
                0, 0,
            ])
            .unwrap();
        encoder.encode_image(&DynamicImage::new_rgb8(8, 5)).unwrap();
        let image = decode(&bytes).unwrap();
        assert_eq!((image.width(), image.height()), (5, 8));
    }

    #[test]
    fn local_image_can_be_previewed_while_open_for_writing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("剪贴板图片.png");
        DynamicImage::new_rgb8(3, 2).save(&path).unwrap();
        let _writer = std::fs::File::options().write(true).open(&path).unwrap();
        assert!(file_picture(&[path.to_str().unwrap().into()]).is_some());
        let _reader = open_local_file(&path).unwrap();
        std::fs::rename(path, temp.path().join("renamed.png")).unwrap();
    }

    #[test]
    fn rejects_oversized_png_before_decoding_pixels() {
        // A valid RGB8 IHDR advertising 60,000 x 60,000, without a huge pixel buffer.
        let mut square = encode(&DynamicImage::new_rgb8(1, 1), ImageFormat::Png).unwrap();
        square[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        square[20..24].copy_from_slice(&60_000u32.to_be_bytes());
        square[29..33].copy_from_slice(&0x0fb0_e215u32.to_be_bytes());
        let strip = encode(&DynamicImage::new_rgb8(100_000, 1), ImageFormat::Png).unwrap();
        for (bytes, dims) in [(square, (60_000, 60_000)), (strip, (100_000, 1))] {
            let reader = ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png);
            assert_eq!(reader.into_dimensions().unwrap(), dims);
            assert!(decode(&bytes).is_none());
        }
    }

    #[test]
    fn only_resident_cloud_reparse_points_are_eligible() {
        use windows::Win32::System::SystemServices::{
            IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_F, IO_REPARSE_TAG_MOUNT_POINT,
            IO_REPARSE_TAG_SYMLINK,
        };
        let eligible = |tag, extra| {
            local_attributes(FILE_ATTRIBUTE_TAG_INFO {
                FileAttributes: FILE_ATTRIBUTE_REPARSE_POINT.0 | extra,
                ReparseTag: tag,
            })
        };
        for tag in [IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_F] {
            assert!(eligible(tag, 0));
            for attr in [
                FILE_ATTRIBUTE_OFFLINE,
                FILE_ATTRIBUTE_RECALL_ON_OPEN,
                FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            ] {
                assert!(!eligible(tag, attr.0));
            }
        }
        for tag in [IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK] {
            assert!(!eligible(tag, 0));
        }
    }

    #[test]
    fn does_not_follow_directory_junction() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("target")).unwrap();
        std::fs::write(temp.path().join(r"target\image.png"), b"image").unwrap();
        let status = std::process::Command::new("cmd.exe")
            .current_dir(temp.path())
            .args(["/d", "/c", "mklink", "/J", "junction", "target"])
            .status()
            .unwrap();
        assert!(status.success());
        let linked = temp.path().join(r"junction\image.png");
        assert!(linked.is_file());
        assert!(open_local_file(&linked).is_none());
    }

    #[test]
    fn skipped_files_keep_the_original_file_list() {
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name).to_str().unwrap().to_owned();
        let valid = path("picture.png");
        DynamicImage::new_rgb8(2, 2).save(&valid).unwrap();
        // The default NTFS data stream exists, but is not an eligible path.
        assert!(open_local_file(Path::new(&format!("{valid}::$DATA"))).is_none());
        std::fs::copy(&valid, path("picture.txt")).unwrap();
        std::fs::write(path("bad.png"), b"not a PNG").unwrap();
        std::fs::create_dir(path("dir.png")).unwrap();
        std::fs::copy(&valid, path("large.png")).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path("large.png"))
            .unwrap()
            .set_len(MAX_BINARY as u64 + 1)
            .unwrap();
        let mut cases = vec![
            vec![format!(r"\\.\{valid}")],
            vec![format!(r"\\?\{valid}")],
            vec![r"C:picture.png".into()],
            vec![path(r"dir.png\..\picture.png")],
            vec![valid.clone(), valid.clone()],
            vec![r"\\localhost\C$\picture.png".into()],
            vec![r"\\?\UNC\localhost\C$\picture.png".into()],
        ];
        for name in [
            "absent.png",
            "bad.png",
            "picture.txt",
            "dir.png",
            "large.png",
        ] {
            cases.push(vec![path(name)]);
        }
        let offline = path("offline.png");
        std::fs::copy(&valid, &offline).unwrap();
        use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_OFFLINE, SetFileAttributesW};
        let name = windows::core::HSTRING::from(&offline);
        // SAFETY: name owns the terminated path to our temporary file.
        unsafe { SetFileAttributesW(&name, FILE_ATTRIBUTE_OFFLINE) }.unwrap();
        cases.push(vec![offline]);
        std::fs::create_dir(path("offline-dir")).unwrap();
        std::fs::copy(&valid, path(r"offline-dir\picture.png")).unwrap();
        let directory = windows::core::HSTRING::from(path("offline-dir"));
        // SAFETY: directory owns the terminated path to our temporary directory.
        unsafe { SetFileAttributesW(&directory, FILE_ATTRIBUTE_OFFLINE) }.unwrap();
        cases.push(vec![path(r"offline-dir\picture.png")]);
        match std::os::windows::fs::symlink_file(&valid, path("link.png")) {
            Ok(()) => cases.push(vec![path("link.png")]),
            Err(e) if e.raw_os_error() == Some(1314) => (), // Symlink privilege not held.
            Err(e) => panic!("{e}"),
        }
        for paths in cases {
            let item = entry(Copy::Files(paths.clone())).unwrap();
            assert_eq!(item.format, FILES);
            assert_eq!(item.paths, paths);
            assert!(item.data.is_empty());
            assert!(
                item.thumbnail.is_none() && item.preview.is_none() && item.dimensions.is_none()
            );
        }
    }

    #[test]
    fn isolated_windows_history_round_trip() {
        const CHILD: &str = "MAKA_TEST_CLIPBOARD_STATION";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    std::thread::current().name().unwrap(),
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        let name: Vec<u16> = format!("MakaTest-{}\0", std::process::id())
            .encode_utf16()
            .collect();
        // SAFETY: only the child uses this private station and desktop; both names are terminated
        // and the handles remain live until the isolated test process exits.
        unsafe {
            let station = CreateWindowStationW(name.as_ptr(), 0, 0x10000000, std::ptr::null());
            assert!(!station.is_null() && SetProcessWindowStation(station) != 0);
            let desktop = CreateDesktopW(
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0x10000000,
                std::ptr::null(),
            );
            assert!(!desktop.is_null() && SetThreadDesktop(desktop) != 0);
        }
        let text = "你好 Maka";
        write(entry(Copy::Text(text.into())).unwrap()).unwrap();
        assert!(read(None).unwrap().entry.is_none());
        let copied = read(Some(-1.0)).unwrap();
        assert_eq!(copied.entry.unwrap().data, text);
        assert!(read(Some(copied.change)).unwrap().entry.is_none());
        for (name, flag) in [
            ("CanIncludeInClipboardHistory", 0u32),
            ("ExcludeClipboardContentFromMonitorProcessing", 1),
        ] {
            let board = Clipboard::new().unwrap();
            raw::set_string(text).unwrap();
            raw::set_without_clear(registered(name).unwrap(), &flag.to_le_bytes()).unwrap();
            drop(board);
            assert!(read(Some(-1.0)).unwrap().entry.is_none());
        }
        let temp = tempfile::tempdir().unwrap();
        let paths: Vec<_> = ["文 件.pdf", "b.png"]
            .map(|name| {
                let path = temp.path().join(name);
                std::fs::write(&path, []).unwrap();
                path.to_str().unwrap().to_owned()
            })
            .into();
        write(entry(Copy::Files(paths.clone())).unwrap()).unwrap();
        assert_eq!(read(Some(-1.0)).unwrap().entry.unwrap().paths, paths);
        let bitmap = encode(&DynamicImage::new_rgb8(8, 5), ImageFormat::Bmp).unwrap();
        clipboard_win::set_clipboard(formats::RawData(formats::CF_DIB), &bitmap[14..]).unwrap();
        let copied = read(Some(-1.0)).unwrap().entry.unwrap();
        assert_eq!(copied.dimensions.as_deref(), Some("8 × 5"));
        assert!(copied.thumbnail.is_some() && copied.preview.is_some());
        let png = copied.data.clone();
        write(copied).unwrap();
        assert!(is_format_avail(formats::CF_DIB));
        assert_eq!(read(Some(-1.0)).unwrap().entry.unwrap().data, png);
        write(entry(Copy::Encoded(PDF, b"%PDF-1.4".to_vec())).unwrap()).unwrap();
        assert_eq!(read(Some(-1.0)).unwrap().entry.unwrap().format, PDF);
    }
}
