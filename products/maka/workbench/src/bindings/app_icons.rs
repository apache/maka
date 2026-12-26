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

use super::{ApplicationHost, execute};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, imageops::FilterType};
use nsh_core::prelude::*;
use std::{
    fs,
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[cfg(not(any(target_os = "macos", windows)))]
const BUILT_INS: &[(&str, &[u8], &[u8])] = &[];
#[cfg(any(target_os = "macos", windows))]
const BUILT_INS: &[(&str, &[u8], &[u8])] = include!(concat!(env!("OUT_DIR"), "/app-icons.rs"));
const MAX_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(any(target_os = "macos", windows, test))]
const FALLBACK_ID: &str = "sky";

#[derive(Clone, JsObject)]
pub struct Preview {
    pub id: String,
    pub preview: String,
}
#[derive(Clone, JsObject)]
pub struct Choice {
    pub id: String,
}
#[derive(Clone, JsObject)]
pub struct Source {
    pub path: String,
}

type Error = Box<dyn std::error::Error + Send + Sync>;

async fn run_with_owner<T: Send + 'static>(
    owner: std::sync::Arc<super::Owner>,
    data_dir: Option<PathBuf>,
    operation: impl FnOnce(PathBuf) -> Result<T, Error> + Send + 'static,
) -> Result<T, String> {
    execute(owner, async move {
        tokio::task::spawn_blocking(move || {
            let dir = data_dir
                .ok_or("No application data directory for this profile")?
                .join("app-icons");
            operation(dir)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
    })
    .await
}

pub async fn run<T: Send + 'static>(
    this: Instance<ApplicationHost>,
    data_dir: Option<PathBuf>,
    operation: impl FnOnce(PathBuf) -> Result<T, Error> + Send + 'static,
) -> Result<T, String> {
    let owner = this.with(|host| host.owner.clone());
    drop(this);
    run_with_owner(owner, data_dir, operation).await
}

fn valid_stem(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn custom_path(dir: &Path, id: &str) -> Result<PathBuf, Error> {
    let stem = id
        .strip_prefix("custom:")
        .filter(|s| valid_stem(s))
        .ok_or("Invalid custom app icon ID")?;
    Ok(dir.join(format!("{stem}.png")))
}

fn read_capped(path: &Path) -> Result<Vec<u8>, Error> {
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("Expected a regular image file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Image exceeds 16 MiB".into());
    }
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<DynamicImage, Error> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err("Choose a PNG or JPEG image".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    if w.min(h) < 128 {
        return Err(
            format!("Image dimensions must be 128–4096 pixels per side (got {w}×{h})").into(),
        );
    }
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

pub fn import(dir: &Path, path: &Path) -> Result<Choice, Error> {
    let image = decode(&read_capped(path)?)?;
    let edge = image.width().min(image.height());
    let square = image
        .crop_imm(
            (image.width() - edge).div_ceil(2),
            (image.height() - edge).div_ceil(2),
            edge,
            edge,
        )
        .resize_exact(1024, 1024, FilterType::Lanczos3);
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    square.write_to(temp.as_file_mut(), ImageFormat::Png)?;
    let id = format!("custom:{}", Uuid::new_v4().simple());
    temp.persist_noclobber(custom_path(dir, &id)?)?;
    Ok(Choice { id })
}

/// Decode a local image (PNG/JPEG/WebP/GIF), center-crop square, resize to 128×128 RGBA PNG,
/// and return a self-contained `data:image/png;base64,...` URI for custom Baka avatars.
pub fn encode_avatar_data_uri(path: &Path) -> Result<String, Error> {
    let bytes = read_capped(path)?;
    let mut reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    if w.min(h) < 16 {
        return Err(format!("Image dimensions must be at least 16×16 pixels (got {w}×{h})").into());
    }
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let edge = image.width().min(image.height());
    let square = image
        .crop_imm(
            (image.width() - edge).div_ceil(2),
            (image.height() - edge).div_ceil(2),
            edge,
            edge,
        )
        .resize_exact(128, 128, FilterType::Lanczos3);
    let mut png = Cursor::new(Vec::new());
    square.to_rgba8().write_to(&mut png, ImageFormat::Png)?;
    Ok(format!(
        "data:image/png;base64,{}",
        STANDARD.encode(png.into_inner())
    ))
}

fn preview(id: String, png: &[u8]) -> Preview {
    Preview {
        id,
        preview: format!("data:image/png;base64,{}", STANDARD.encode(png)),
    }
}

fn thumbnail(path: &Path) -> Result<Vec<u8>, Error> {
    let image = decode(&read_capped(path)?)?;
    let mut png = Cursor::new(Vec::new());
    image
        .thumbnail(96, 96)
        .to_rgba8()
        .write_to(&mut png, ImageFormat::Png)?;
    Ok(png.into_inner())
}

pub fn list(dir: &Path) -> Result<Vec<Preview>, Error> {
    let mut icons: Vec<_> = BUILT_INS
        .iter()
        .map(|(id, _, thumb)| preview((*id).into(), thumb))
        .collect();
    let entries = match fs::read_dir(dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(icons),
        entries => entries?,
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if let Some(stem) = name
            .to_str()
            .and_then(|n| n.strip_suffix(".png"))
            .filter(|s| valid_stem(s))
            && entry.file_type()?.is_file()
        {
            paths.push((format!("custom:{stem}"), entry.path()));
        }
    }
    paths.sort_unstable();
    for (id, path) in paths {
        let png = match thumbnail(&path) {
            Ok(png) => png,
            Err(error) => {
                eprintln!("maka-workbench: skipping app icon {id}: {error}");
                continue;
            }
        };
        icons.push(preview(id, &png));
    }
    Ok(icons)
}

pub fn remove(dir: &Path, id: &str) -> Result<(), Error> {
    match fs::remove_file(custom_path(dir, id)?) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => Ok(result?),
    }
}

#[cfg(any(target_os = "macos", windows, test))]
#[derive(Clone, Copy)]
enum Target {
    #[cfg(any(target_os = "macos", test))]
    Macos,
    #[cfg(any(windows, test))]
    Windows,
}

#[cfg(target_os = "macos")]
const TARGET: Target = Target::Macos;
#[cfg(windows)]
const TARGET: Target = Target::Windows;

#[cfg(any(target_os = "macos", windows, test))]
fn fallback_png<'a>(
    target: Target,
    built_ins: &[(&str, &'a [u8], &'a [u8])],
) -> Result<Option<std::borrow::Cow<'a, [u8]>>, Error> {
    match target {
        // Sky is the geometric mark embedded in the Windows executable.
        #[cfg(any(windows, test))]
        Target::Windows => {
            let _ = built_ins;
            Ok(None)
        }
        #[cfg(any(target_os = "macos", test))]
        Target::Macos => built_ins
            .iter()
            .find(|(name, _, _)| *name == FALLBACK_ID)
            .map(|(_, png, _)| Some(std::borrow::Cow::Borrowed(*png)))
            .ok_or_else(|| format!("Missing built-in app icon {FALLBACK_ID}").into()),
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn resolve_built_in<'a>(
    target: Target,
    built_ins: &[(&str, &'a [u8], &'a [u8])],
    id: &str,
) -> Option<Option<std::borrow::Cow<'a, [u8]>>> {
    let (_, png, _) = built_ins.iter().find(|(name, _, _)| *name == id)?;
    Some(match target {
        #[cfg(any(windows, test))]
        Target::Windows if id == FALLBACK_ID => None,
        #[cfg(any(windows, test))]
        Target::Windows => Some(std::borrow::Cow::Borrowed(*png)),
        #[cfg(any(target_os = "macos", test))]
        Target::Macos => Some(std::borrow::Cow::Borrowed(*png)),
    })
}

#[cfg(any(target_os = "macos", windows, test))]
fn resolve_applied_png<'a>(
    target: Target,
    built_ins: &[(&str, &'a [u8], &'a [u8])],
    dir: &Path,
    id: &str,
) -> Result<Option<std::borrow::Cow<'a, [u8]>>, Error> {
    if let Some(built_in) = resolve_built_in(target, built_ins, id) {
        return Ok(built_in);
    }
    match custom_path(dir, id) {
        Ok(path) => {
            let loaded = match target {
                #[cfg(any(target_os = "macos", test))]
                Target::Macos => read_capped(&path).and_then(|bytes| {
                    decode(&bytes)?;
                    Ok(bytes)
                }),
                #[cfg(any(windows, test))]
                Target::Windows => thumbnail(&path),
            };
            match loaded {
                Ok(bytes) => Ok(Some(std::borrow::Cow::Owned(bytes))),
                Err(error) => {
                    eprintln!(
                        "maka-workbench: falling back to {FALLBACK_ID} for app icon {id}: {error}"
                    );
                    fallback_png(target, built_ins)
                }
            }
        }
        Err(error) if id.starts_with("custom:") => Err(error),
        Err(_) => {
            eprintln!("maka-workbench: falling back to {FALLBACK_ID} for unknown app icon {id}");
            fallback_png(target, built_ins)
        }
    }
}

#[cfg(any(windows, test))]
fn wrap_png_as_ico(png: &[u8]) -> Result<Vec<u8>, Error> {
    const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || &png[..8] != PNG_SIGNATURE || &png[12..16] != b"IHDR" {
        return Err("Invalid PNG image for Windows icon".into());
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return Err(format!("Unsupported ICO dimensions {width}x{height}").into());
    }
    let payload_len =
        u32::try_from(png.len()).map_err(|_| "PNG icon payload exceeds ICO size limit")?;
    let mut ico = Vec::with_capacity(22 + png.len());
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    ico.extend_from_slice(&1u16.to_le_bytes()); // image count = 1
    ico.push(if width == 256 { 0 } else { width as u8 });
    ico.push(if height == 256 { 0 } else { height as u8 });
    ico.push(0); // color palette count
    ico.push(0); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // color planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    ico.extend_from_slice(&payload_len.to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // data offset
    ico.extend_from_slice(png);
    Ok(ico)
}

#[cfg(windows)]
mod windows_shortcuts {
    use super::{Error, wrap_png_as_ico};
    use std::{
        fs,
        io::{self, Write},
        path::{Path, PathBuf},
    };
    use windows::{
        Win32::{
            Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK},
            Storage::EnhancedStorage::PKEY_AppUserModel_ID,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IPersistFile, STGM, STGM_READ, STGM_READWRITE,
            },
            UI::Shell::{
                GetCurrentProcessExplicitAppUserModelID, IShellLinkW,
                PropertiesSystem::IPropertyStore, SHCNE_UPDATEITEM, SHCNF_FLUSHNOWAIT, SHCNF_PATHW,
                SHChangeNotify, SLGP_RAWPATH, ShellLink,
            },
        },
        core::{HSTRING, Interface, PCWSTR},
    };

    const DEFAULT_APP_USER_MODEL_ID: &str = "org.apache.maka.desktop";
    const ICON_FILE_PREFIX: &str = "taskbar-";

    fn current_app_user_model_id() -> String {
        // SAFETY: Win32 allocates the returned PWSTR with the COM task allocator;
        // we free it with CoTaskMemFree immediately after copying into a String.
        unsafe {
            if let Ok(raw) = GetCurrentProcessExplicitAppUserModelID()
                && !raw.is_null()
            {
                let aumid = raw.to_string().ok();
                CoTaskMemFree(Some(raw.0.cast()));
                if let Some(aumid) = aumid
                    && !aumid.is_empty()
                {
                    return aumid;
                }
            }
        }
        DEFAULT_APP_USER_MODEL_ID.to_owned()
    }

    fn icon_file_prefix(aumid: &str, exe: &str) -> String {
        // Older ICO names lack installation identity and may still be referenced by other pins.
        let scope = format!("{aumid}\0{exe}").to_ascii_lowercase();
        format!(
            "{ICON_FILE_PREFIX}install-{:016x}-",
            fnv1a_64(scope.as_bytes())
        )
    }

    fn is_scoped_ico_file(file_name: &str, prefix: &str) -> bool {
        let Some(hash) = file_name
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(".ico"))
        else {
            return false;
        };
        hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())
    }

    struct ComGuard(bool);
    impl ComGuard {
        fn init() -> Result<Self, Error> {
            // SAFETY: thread-local COM initialization paired with Drop::drop.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self(true))
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self(false))
            } else {
                Err(windows::core::Error::from(hr).into())
            }
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: matches a successful CoInitializeEx on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) fn strip_verbatim_prefix(path: &Path) -> String {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            if rest
                .as_bytes()
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(br"UNC\"))
            {
                return format!(r"\\{}", &rest[4..]);
            }
            return rest.to_owned();
        }
        text.into_owned()
    }

    fn normalize_windows_path(path: &Path) -> String {
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        strip_verbatim_prefix(&canonical)
    }

    fn fnv1a_64(bytes: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }

    fn candidate_shortcuts() -> Vec<io::Result<PathBuf>> {
        fn add_if_present(paths: &mut Vec<io::Result<PathBuf>>, path: PathBuf) {
            match path.try_exists() {
                Ok(true) => paths.push(Ok(path)),
                Ok(false) => {}
                Err(error) => paths.push(Err(error)),
            }
        }

        let mut paths = Vec::new();
        if let Some(roaming) = dirs::config_dir() {
            add_if_present(
                &mut paths,
                roaming.join(r"Microsoft\Windows\Start Menu\Programs\Maka.lnk"),
            );
            let pinned_dir =
                roaming.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar");
            match fs::read_dir(pinned_dir) {
                Ok(entries) => paths.extend(entries.filter_map(|entry| {
                    let path = match entry {
                        Ok(entry) => entry.path(),
                        Err(error) => return Some(Err(error)),
                    };
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
                        .then_some(Ok(path))
                })),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => paths.push(Err(error)),
            }
        }
        if let Some(desktop) = dirs::desktop_dir() {
            add_if_present(&mut paths, desktop.join("Maka.lnk"));
        }
        paths
    }

    fn ensure_taskbar_ico(dir: &Path, target: &Path, ico: &[u8]) -> Result<(), Error> {
        if target.is_file() {
            return Ok(());
        }
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        temp.write_all(ico)?;
        temp.as_file().sync_all()?;
        match temp.persist_noclobber(target) {
            Ok(_) => Ok(()),
            Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(err) => Err(err.error.into()),
        }
    }

    fn cleanup_stale_icos(dir: &Path, prefix: &str, keep: Option<&Path>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let keep_name = keep.and_then(Path::file_name);
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if is_scoped_ico_file(name_str, prefix) && keep_name != Some(name.as_os_str()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn shortcut_icon<'a>(
        link: &IShellLinkW,
        expected_exe: &'a str,
        desired_icon: &'a str,
        expected_aumid: &str,
    ) -> windows::core::Result<Option<&'a str>> {
        let store: IPropertyStore = link.cast()?;
        // SAFETY: reading a standard shell property from a loaded IShellLinkW.
        let aumid = unsafe { store.GetValue(&PKEY_AppUserModel_ID)? }.to_string();
        if !aumid.eq_ignore_ascii_case(expected_aumid) {
            return Ok(None);
        }
        let mut target_buf = [0u16; 1024];
        // SAFETY: target_buf is a valid writable UTF-16 buffer for GetPath.
        unsafe {
            link.GetPath(&mut target_buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        }
        let target = wide_to_string(&target_buf);
        if target.is_empty() {
            return Ok(None);
        }
        let target = normalize_windows_path(Path::new(&target));
        if target.eq_ignore_ascii_case(expected_exe) {
            return Ok(Some(desired_icon));
        }

        // Older taskbar pins launch through the sibling service but take their default
        // icon from the desktop shell. Clearing IconLocation would expose the service icon.
        if !expected_aumid.eq_ignore_ascii_case(DEFAULT_APP_USER_MODEL_ID)
            || !Path::new(expected_exe)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("maka-desktop-shell.exe"))
            || !target.eq_ignore_ascii_case(
                &Path::new(expected_exe)
                    .with_file_name("maka-service.exe")
                    .to_string_lossy(),
            )
        {
            return Ok(None);
        }
        let mut args = [0u16; 1024];
        // SAFETY: args is a writable UTF-16 buffer for GetArguments.
        unsafe { link.GetArguments(&mut args)? };
        if !matches!(
            wide_to_string(&args).split_ascii_whitespace().next(),
            Some("desktop" | r#""desktop""#)
        ) {
            return Ok(None);
        }
        Ok(Some(if desired_icon.is_empty() {
            expected_exe
        } else {
            desired_icon
        }))
    }

    fn read_icon_location(link: &IShellLinkW) -> windows::core::Result<(String, i32)> {
        let mut buf = [0u16; 1024];
        let mut index = 0i32;
        // SAFETY: buf is writable and index is a valid out pointer.
        unsafe { link.GetIconLocation(&mut buf, &mut index)? };
        Ok((wide_to_string(&buf), index))
    }

    fn icon_matches_desired(current_icon: &str, current_index: i32, desired_icon: &str) -> bool {
        current_index == 0 && current_icon.eq_ignore_ascii_case(desired_icon)
    }

    enum ShortcutState {
        Unrelated,
        Current,
        NeedsUpdate,
    }

    fn sync_shortcut(
        lnk_path: &Path,
        access: STGM,
        desired_icon: &str,
        expected_exe: &str,
        expected_aumid: &str,
    ) -> windows::core::Result<ShortcutState> {
        // SAFETY: ShellLink is a standard in-proc shell COM class.
        let link: IShellLinkW =
            unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? };
        let persist: IPersistFile = link.cast()?;
        let lnk_wide = HSTRING::from(lnk_path.as_os_str());
        // SAFETY: lnk_wide is NUL-terminated; STGM_READWRITE preserves existing property store entries.
        unsafe { persist.Load(PCWSTR(lnk_wide.as_ptr()), access)? };
        let Some(desired_icon) = shortcut_icon(&link, expected_exe, desired_icon, expected_aumid)?
        else {
            return Ok(ShortcutState::Unrelated);
        };
        let (cur_icon, cur_index) = read_icon_location(&link)?;
        if icon_matches_desired(&cur_icon, cur_index, desired_icon) {
            return Ok(ShortcutState::Current);
        }
        if access == STGM_READ {
            return Ok(ShortcutState::NeedsUpdate);
        }
        let icon_wide = HSTRING::from(desired_icon);
        // SAFETY: icon_wide and lnk_wide remain live across COM calls.
        unsafe {
            link.SetIconLocation(PCWSTR(icon_wide.as_ptr()), 0)?;
            persist.Save(PCWSTR(lnk_wide.as_ptr()), true)?;
            SHChangeNotify(
                SHCNE_UPDATEITEM,
                SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                Some(lnk_wide.as_ptr().cast()),
                None,
            );
        }
        Ok(ShortcutState::Current)
    }

    pub(super) fn sync_shortcuts(
        dir: &Path,
        png: Option<&[u8]>,
        shortcuts: &[io::Result<PathBuf>],
        current_exe: &Path,
        expected_aumid: &str,
    ) -> Result<(), Error> {
        if shortcuts.is_empty() {
            return Ok(());
        }
        let _com = ComGuard::init()?;
        let expected_exe = normalize_windows_path(current_exe);
        let prefix = icon_file_prefix(expected_aumid, &expected_exe);

        // Compute the content-addressed target path in memory before scanning shortcuts so
        // the read-only pass can skip already-matching shortcuts without opening STGM_READWRITE
        // or writing an .ico file when no shortcut matches this binary.
        let desired_ico = match png {
            Some(bytes) => {
                let ico = wrap_png_as_ico(bytes)?;
                // Content-addressed filename busts Explorer's per-path icon cache on icon switch,
                // and the prefix limits cleanup to this installation and channel.
                let path = dir.join(format!("{prefix}{:016x}.ico", fnv1a_64(&ico)));
                Some((ico, path))
            }
            None => None,
        };
        let desired_icon = desired_ico
            .as_ref()
            .map(|(_, path)| strip_verbatim_prefix(path))
            .unwrap_or_default();

        let sync = |path: &Path, access| {
            sync_shortcut(path, access, &desired_icon, &expected_exe, expected_aumid)
        };
        let mut matched_any = false;
        let mut all_updated = true;
        let mut to_update = Vec::new();
        for candidate in shortcuts {
            let path = match candidate {
                Ok(path) => path,
                Err(error) => {
                    all_updated = false;
                    eprintln!(
                        "maka-workbench: Windows shortcut discovery failed ({:?})",
                        error.kind()
                    );
                    continue;
                }
            };
            match sync(path, STGM_READ) {
                Ok(ShortcutState::Unrelated) => continue,
                Ok(ShortcutState::Current) => {}
                Ok(ShortcutState::NeedsUpdate) => to_update.push(path),
                Err(error) => {
                    all_updated = false;
                    eprintln!(
                        "maka-workbench: Windows shortcut scan failed ({:?})",
                        error.code()
                    );
                    continue;
                }
            }
            matched_any = true;
        }
        if !matched_any {
            return Ok(());
        }

        if let Some((ico, ico_path)) = desired_ico.as_ref() {
            ensure_taskbar_ico(dir, ico_path, ico)?;
        }

        for path in to_update {
            match sync(path, STGM_READWRITE) {
                Ok(ShortcutState::Current) => {}
                Ok(_) => all_updated = false,
                Err(error) => {
                    all_updated = false;
                    eprintln!(
                        "maka-workbench: Windows shortcut update failed ({:?})",
                        error.code()
                    );
                }
            }
        }
        if all_updated {
            cleanup_stale_icos(
                dir,
                &prefix,
                desired_ico.as_ref().map(|(_, path)| path.as_path()),
            );
        }
        Ok(())
    }

    pub(super) fn sync_applied_icon(dir: &Path, png: Option<&[u8]>) -> Result<(), Error> {
        let current_exe = std::env::current_exe()?;
        let shortcuts = candidate_shortcuts();
        let expected_aumid = current_app_user_model_id();
        sync_shortcuts(dir, png, &shortcuts, &current_exe, &expected_aumid)
    }
}

pub async fn apply(
    this: Instance<ApplicationHost>,
    data_dir: Option<PathBuf>,
    id: String,
) -> Result<(), String> {
    #[cfg(any(target_os = "macos", windows))]
    {
        let owner = this.with(|host| host.owner.clone());
        drop(this);
        #[cfg(windows)]
        let shortcut_dir = data_dir.as_ref().map(|dir| dir.join("app-icons"));
        let png = match resolve_built_in(TARGET, BUILT_INS, &id) {
            Some(png) => png,
            None => {
                run_with_owner(owner.clone(), data_dir, move |dir| {
                    resolve_applied_png(TARGET, BUILT_INS, &dir, &id)
                })
                .await?
            }
        };
        #[cfg(target_os = "macos")]
        {
            use objc2::{AnyThread, MainThreadMarker};
            use objc2_app_kit::{NSApplication, NSImage};
            use objc2_foundation::NSData;

            let _ = owner;
            let png = png.ok_or("Could not resolve Dock icon")?;
            run_on_main_thread(move || {
                let main = MainThreadMarker::new().ok_or("Dock icon requires the main thread")?;
                let icon = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png))
                    .ok_or("Could not load Dock icon")?;
                // SAFETY: AppKit receives a non-null image on the main thread.
                unsafe {
                    NSApplication::sharedApplication(main).setApplicationIconImage(Some(&icon))
                };
                Ok(())
            })
            .await
            .map_err(|error| error.to_string())?
        }
        #[cfg(windows)]
        {
            let shortcut_png = png.clone();
            run_on_main_thread(move || {
                nsh_platform_windows::set_application_icon(png.as_deref())
                    .map_err(|err| err.to_string())
            })
            .await
            .map_err(|err| err.to_string())??;
            if let Some(dir) = shortcut_dir {
                let _ = execute(owner, async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        // Windows 11 Taskbar resolves icons from matching AppUserModelID shortcuts
                        // rather than WM_SETICON; sync matching per-user shortcuts on a worker thread.
                        if let Err(error) =
                            windows_shortcuts::sync_applied_icon(&dir, shortcut_png.as_deref())
                        {
                            eprintln!(
                                "maka-workbench: failed to sync Windows app icon shortcuts: {error}"
                            );
                        }
                    })
                    .await;
                    Ok(())
                })
                .await;
            }
            Ok(())
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (this, data_dir, id);
        Err("App icon changes require macOS or Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GenericImageView, Rgb, RgbImage};

    #[test]
    fn imports_a_center_crop_and_preserves_existing_electron_art() -> Result<(), Error> {
        let profile = tempfile::tempdir()?;
        let dir = profile.path().join("app-icons");
        fs::create_dir(&dir)?;
        let old_id = "custom:00112233445566778899aabbccddeeff";
        let legacy = custom_path(&dir, old_id)?;
        let rgb = RgbImage::from_fn(384, 128, |x, _| {
            if (128..256).contains(&x) {
                Rgb([0, 255, 0])
            } else {
                Rgb([255, 0, 0])
            }
        });
        rgb.save(&legacy)?;
        fs::write(dir.join("00000000000000000000000000000000.png"), b"corrupt")?;
        let source = profile.path().join("upload.bin");
        rgb.save_with_format(&source, ImageFormat::Jpeg)?;
        let Choice { id } = import(&dir, &source)?;
        let stem = id.strip_prefix("custom:").unwrap();
        assert_eq!(Uuid::parse_str(stem)?.get_version_num(), 4);
        let stored = image::open(dir.join(format!("{stem}.png")))?;
        assert_eq!(stored.dimensions(), (1024, 1024));
        assert!(stored.get_pixel(10, 512)[1] > 245);
        assert!(stored.get_pixel(1013, 512)[1] > 245);
        let icons = list(&dir)?;
        let ids: Vec<_> = icons
            .iter()
            .filter(|icon| icon.id.starts_with("custom:"))
            .map(|icon| icon.id.as_str())
            .collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&old_id) && ids.contains(&id.as_str()));
        let preview = icons.iter().find(|icon| icon.id == id).unwrap();
        let bytes = STANDARD.decode(
            preview
                .preview
                .strip_prefix("data:image/png;base64,")
                .unwrap(),
        )?;
        assert_eq!(image::load_from_memory(&bytes)?.dimensions(), (96, 96));
        remove(&dir, &id)?;
        remove(&dir, &id)?;
        assert!(legacy.is_file());
        assert!(!custom_path(&dir, &id)?.exists());
        Ok(())
    }

    #[test]
    fn rejects_wrong_format_dimensions_size_and_unsafe_ids() -> Result<(), Error> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("app-icons");
        let source = tmp.path().join("input");
        for (w, h, format) in [
            (128, 128, ImageFormat::Bmp),
            (127, 128, ImageFormat::Png),
            (4097, 128, ImageFormat::Png),
        ] {
            RgbImage::new(w, h).save_with_format(&source, format)?;
            assert!(import(&dir, &source).is_err());
        }
        fs::File::create(&source)?.set_len(MAX_BYTES + 1)?;
        assert!(
            read_capped(&source)
                .unwrap_err()
                .to_string()
                .contains("16 MiB")
        );
        for id in [
            "default",
            "custom:../input",
            "custom:0000000000000000000000000000000A",
        ] {
            assert!(remove(&dir, id).is_err());
        }
        assert!(!dir.exists());
        Ok(())
    }

    #[test]
    fn falls_back_to_sky_for_missing_corrupt_or_unknown_icons() -> Result<(), Error> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("app-icons");
        fs::create_dir(&dir)?;
        let built_ins: &[(&str, &[u8], &[u8])] = &[
            ("sky", b"sky-png", b"sky-thumb"),
            ("ink", b"ink-png", b"ink-thumb"),
        ];
        assert_eq!(
            resolve_applied_png(Target::Macos, built_ins, &dir, "sky")?.as_deref(),
            Some(b"sky-png".as_slice())
        );
        assert_eq!(
            resolve_applied_png(Target::Windows, built_ins, &dir, "sky")?.as_deref(),
            None
        );
        assert_eq!(
            resolve_applied_png(Target::Macos, built_ins, &dir, "ink")?.as_deref(),
            Some(b"ink-png".as_slice())
        );
        assert_eq!(
            resolve_applied_png(Target::Windows, built_ins, &dir, "ink")?.as_deref(),
            Some(b"ink-png".as_slice())
        );

        let valid_id = "custom:00112233445566778899aabbccddeeff";
        let valid_path = custom_path(&dir, valid_id)?;
        RgbImage::new(128, 128).save_with_format(&valid_path, ImageFormat::Png)?;
        let valid_bytes = fs::read(&valid_path)?;
        assert_eq!(
            resolve_applied_png(Target::Macos, built_ins, &dir, valid_id)?.as_deref(),
            Some(valid_bytes.as_slice())
        );
        let win_custom = resolve_applied_png(Target::Windows, built_ins, &dir, valid_id)?
            .expect("windows custom icon bytes");
        let win_image = image::load_from_memory(&win_custom)?;
        assert_eq!(win_image.dimensions(), (96, 96));
        assert_eq!(win_image.color(), image::ColorType::Rgba8);

        let missing_id = "custom:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let corrupt_id = "custom:00000000000000000000000000000000";
        fs::write(custom_path(&dir, corrupt_id)?, b"corrupt")?;
        let oversized_id = "custom:ffffffffffffffffffffffffffffffff";
        fs::File::create(custom_path(&dir, oversized_id)?)?.set_len(MAX_BYTES + 1)?;

        for id in [missing_id, corrupt_id, oversized_id, "retired-preset"] {
            assert_eq!(
                resolve_applied_png(Target::Macos, built_ins, &dir, id)?.as_deref(),
                Some(b"sky-png".as_slice())
            );
            assert_eq!(
                resolve_applied_png(Target::Windows, built_ins, &dir, id)?.as_deref(),
                None
            );
        }
        assert!(resolve_applied_png(Target::Macos, built_ins, &dir, "custom:../input").is_err());
        assert!(resolve_applied_png(Target::Windows, built_ins, &dir, "custom:../input").is_err());
        Ok(())
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn ships_the_official_app_icon_catalog_with_thumbnails() -> Result<(), Error> {
        let tmp = tempfile::tempdir()?;
        let empty = tmp.path().join("empty");
        let icons = list(&empty)?;
        assert_eq!(icons.len(), 40);
        assert_eq!(icons[0].id, "default");
        let native = if cfg!(windows) { 256 } else { 1024 };
        for (id, art, thumb) in BUILT_INS {
            let native_img = image::load_from_memory(art)?;
            assert_eq!(native_img.dimensions(), (native, native));
            if cfg!(windows) {
                let rgba = native_img.to_rgba8();
                let (mut min_x, mut min_y, mut max_x, mut max_y) = (native, native, 0u32, 0u32);
                for (x, y, pixel) in rgba.enumerate_pixels() {
                    if pixel[3] > 0 {
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                    }
                }
                assert!(
                    max_x >= min_x
                        && max_x - min_x + 1 >= 230
                        && max_y >= min_y
                        && max_y - min_y + 1 >= 230,
                    "Windows icon {id} should crop macOS outer margin to fill >=90% of 256px canvas",
                );
            }
            assert_eq!(image::load_from_memory(thumb)?.dimensions(), (96, 96));
        }
        let sky = BUILT_INS
            .iter()
            .find(|(id, _, _)| *id == FALLBACK_ID)
            .map(|(_, art, _)| *art)
            .unwrap();
        let ink = BUILT_INS
            .iter()
            .find(|(id, _, _)| *id == "ink")
            .map(|(_, art, _)| *art)
            .unwrap();
        let expected_fallback = (!cfg!(windows)).then_some(sky);
        assert_eq!(
            resolve_applied_png(TARGET, BUILT_INS, &empty, FALLBACK_ID)?.as_deref(),
            expected_fallback
        );
        assert_eq!(
            resolve_applied_png(TARGET, BUILT_INS, &empty, "ink")?.as_deref(),
            Some(ink)
        );
        assert_eq!(
            resolve_applied_png(
                TARGET,
                BUILT_INS,
                &empty,
                "custom:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            )?
            .as_deref(),
            expected_fallback
        );
        assert!(resolve_applied_png(TARGET, BUILT_INS, &empty, "custom:../input").is_err());

        let custom_dir = tmp.path().join("app-icons");
        let jpeg = tmp.path().join("photo.jpg");
        RgbImage::new(256, 256).save_with_format(&jpeg, ImageFormat::Jpeg)?;
        let Choice { id } = import(&custom_dir, &jpeg)?;
        let resolved = resolve_applied_png(TARGET, BUILT_INS, &custom_dir, &id)?
            .expect("imported JPEG resolves to PNG bytes");
        let decoded = image::load_from_memory(&resolved)?;
        let custom_native = if cfg!(windows) { 96 } else { 1024 };
        assert_eq!(decoded.dimensions(), (custom_native, custom_native));
        if cfg!(windows) {
            assert_eq!(decoded.color(), image::ColorType::Rgba8);
        }
        Ok(())
    }

    #[test]
    fn wraps_png_into_valid_ico_header_and_rejects_oversized_png() -> Result<(), Error> {
        let mut png96 = Cursor::new(Vec::new());
        RgbImage::new(96, 96).write_to(&mut png96, ImageFormat::Png)?;
        let png96 = png96.into_inner();
        let ico = wrap_png_as_ico(&png96)?;
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 96);
        assert_eq!(ico[7], 96);
        assert_eq!(&ico[22..], png96.as_slice());

        let mut png256 = Cursor::new(Vec::new());
        RgbImage::new(256, 256).write_to(&mut png256, ImageFormat::Png)?;
        let ico256 = wrap_png_as_ico(&png256.into_inner())?;
        assert_eq!(ico256[6], 0);
        assert_eq!(ico256[7], 0);

        let mut png512 = Cursor::new(Vec::new());
        RgbImage::new(512, 512).write_to(&mut png512, ImageFormat::Png)?;
        assert!(wrap_png_as_ico(&png512.into_inner()).is_err());
        assert!(wrap_png_as_ico(b"not a png").is_err());
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn syncs_matching_windows_shortcuts_and_cleans_up_stale_icos() -> Result<(), Error> {
        use std::os::windows::fs::OpenOptionsExt;

        use windows::{
            Win32::{
                Storage::EnhancedStorage::PKEY_AppUserModel_ID,
                System::Com::{
                    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
                    CoInitializeEx, CoUninitialize, IPersistFile, STGM_READ,
                    StructuredStorage::PROPVARIANT,
                },
                UI::Shell::{IShellLinkW, PropertiesSystem::IPropertyStore, ShellLink},
            },
            core::{HSTRING, Interface, PCWSTR},
        };

        fn create_shortcut(
            lnk: &Path,
            target: &Path,
            aumid: &str,
            args: &str,
        ) -> Result<(), Error> {
            unsafe {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let target_w = HSTRING::from(target.as_os_str());
                link.SetPath(PCWSTR(target_w.as_ptr()))?;
                link.SetArguments(&HSTRING::from(args))?;
                let store: IPropertyStore = link.cast()?;
                let val = PROPVARIANT::from(aumid);
                store.SetValue(&PKEY_AppUserModel_ID, &val)?;
                store.Commit()?;
                let persist: IPersistFile = link.cast()?;
                let lnk_w = HSTRING::from(lnk.as_os_str());
                persist.Save(PCWSTR(lnk_w.as_ptr()), true)?;
            }
            Ok(())
        }

        fn load_shortcut(lnk: &Path) -> Result<IShellLinkW, Error> {
            unsafe {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let persist: IPersistFile = link.cast()?;
                let lnk_w = HSTRING::from(lnk.as_os_str());
                persist.Load(PCWSTR(lnk_w.as_ptr()), STGM_READ)?;
                Ok(link)
            }
        }

        fn launch_info(lnk: &Path) -> Result<(Vec<u16>, Vec<u16>, String), Error> {
            let link = load_shortcut(lnk)?;
            let store: IPropertyStore = link.cast()?;
            let mut target = vec![0; 1024];
            let mut args = vec![0; 1024];
            // SAFETY: the loaded link owns the property store and both output buffers are writable.
            unsafe {
                link.GetPath(&mut target, std::ptr::null_mut(), 0)?;
                link.GetArguments(&mut args)?;
                target.truncate(target.iter().position(|&c| c == 0).unwrap_or(target.len()));
                args.truncate(args.iter().position(|&c| c == 0).unwrap_or(args.len()));
                Ok((
                    target,
                    args,
                    store.GetValue(&PKEY_AppUserModel_ID)?.to_string(),
                ))
            }
        }

        fn read_shortcut(lnk: &Path) -> Result<(String, i32, String), Error> {
            let link = load_shortcut(lnk)?;
            unsafe {
                let mut buf = [0u16; 1024];
                let mut idx = 0i32;
                link.GetIconLocation(&mut buf, &mut idx)?;
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let icon = String::from_utf16_lossy(&buf[..len]);
                let store: IPropertyStore = link.cast()?;
                let aumid = store.GetValue(&PKEY_AppUserModel_ID)?.to_string();
                Ok((icon, idx, aumid))
            }
        }

        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let should_uninit = hr.is_ok();
        let result = (|| -> Result<(), Error> {
            let tmp = tempfile::tempdir()?;
            let dir = tmp.path().join("app-icons");
            let exe = tmp.path().join("maka-desktop-shell.exe");
            let other_exe = tmp.path().join("other.exe");
            fs::write(&exe, b"")?;
            fs::write(&other_exe, b"")?;

            let matching = tmp.path().join("Maka.lnk");
            let matching_desktop = tmp.path().join("MakaDesktop.lnk");
            let foreign_aumid = tmp.path().join("Other.lnk");
            let foreign_exe = tmp.path().join("OtherExeMaka.lnk");
            let dev_pinned = tmp.path().join("MakaDevPinned.lnk");
            let dev_exe = tmp.path().join("maka-desktop-shell-dev.exe");
            fs::write(&dev_exe, b"")?;
            const RELEASE_AUMID: &str = "org.apache.maka.desktop";
            const DEV_AUMID: &str = "org.apache.maka.desktop.dev";
            create_shortcut(&matching, &exe, RELEASE_AUMID, "")?;
            create_shortcut(&matching_desktop, &exe, RELEASE_AUMID, "")?;
            create_shortcut(&foreign_aumid, &exe, "com.example.other", "")?;
            create_shortcut(&foreign_exe, &other_exe, RELEASE_AUMID, "")?;
            create_shortcut(&dev_pinned, &dev_exe, DEV_AUMID, "")?;

            let service = tmp.path().join("maka-service.exe");
            fs::write(&service, b"")?;
            let pinned = tmp.path().join("Pinned.lnk");
            let host_command = tmp.path().join("Host.lnk");
            create_shortcut(&host_command, &service, RELEASE_AUMID, "host")?;
            let other_command = tmp.path().join("OtherCommand.lnk");
            create_shortcut(
                &pinned,
                &service,
                RELEASE_AUMID,
                r#"desktop --root "C:\Maka Root""#,
            )?;
            create_shortcut(
                &other_command,
                &service,
                RELEASE_AUMID,
                r#""desktop"-other"#,
            )?;

            let ink = BUILT_INS
                .iter()
                .find(|(id, _, _)| *id == "ink")
                .map(|(_, art, _)| *art)
                .unwrap();
            let gold = BUILT_INS
                .iter()
                .find(|(id, _, _)| *id == "gold")
                .map(|(_, art, _)| *art)
                .unwrap();

            let all = [
                pinned.clone(),
                other_command.clone(),
                host_command.clone(),
                matching.clone(),
                matching_desktop.clone(),
                foreign_aumid.clone(),
                foreign_exe.clone(),
                dev_pinned.clone(),
            ]
            .map(Ok);
            windows_shortcuts::sync_shortcuts(&dir, Some(ink), &all, &exe, RELEASE_AUMID)?;

            let (icon1, idx1, aumid1) = read_shortcut(&matching)?;
            assert_eq!(idx1, 0);
            assert_eq!(aumid1, RELEASE_AUMID);
            assert!(Path::new(&icon1).is_file(), "expected ICO file at {icon1}");
            assert_eq!(Path::new(&read_shortcut(&pinned)?.0), Path::new(&icon1));
            assert!(read_shortcut(&other_command)?.0.is_empty());
            assert!(read_shortcut(&host_command)?.0.is_empty());
            assert_eq!(read_shortcut(&matching_desktop)?.0, icon1);
            assert_eq!(read_shortcut(&foreign_aumid)?.0, "");
            assert_eq!(read_shortcut(&foreign_exe)?.0, "");
            assert_eq!(read_shortcut(&dev_pinned)?.0, "");

            let second = tmp.path().join("Second Install");
            fs::create_dir(&second)?;
            let second_exe = second.join("maka-desktop-shell.exe");
            let second_service = second.join("maka-service.exe");
            fs::write(&second_exe, b"")?;
            fs::write(&second_service, b"")?;
            let second_pin = second.join("Pinned.lnk");
            create_shortcut(
                &second_pin,
                &second_service,
                RELEASE_AUMID,
                r#""desktop" --root "C:\Second Root""#,
            )?;
            let launch = launch_info(&second_pin)?;
            let both = [pinned.clone(), second_pin.clone()].map(Ok);
            let legacy = dir.join("taskbar-1234567890abcdef.ico");
            fs::copy(&icon1, &legacy)?;
            windows_shortcuts::sync_shortcuts(
                &dir,
                Some(ink),
                &both,
                &second_exe,
                &RELEASE_AUMID.to_ascii_uppercase(),
            )?;
            assert!(Path::new(&read_shortcut(&second_pin)?.0).is_file());
            windows_shortcuts::sync_shortcuts(&dir, Some(gold), &both, &second_exe, RELEASE_AUMID)?;
            assert_eq!(launch_info(&second_pin)?, launch);
            let second_icon = read_shortcut(&second_pin)?.0;
            assert!(Path::new(&second_icon).is_file());
            assert_eq!(Path::new(&read_shortcut(&pinned)?.0), Path::new(&icon1));
            assert!(Path::new(&icon1).is_file());
            windows_shortcuts::sync_shortcuts(&dir, Some(ink), &both, &exe, RELEASE_AUMID)?;
            assert!(Path::new(&second_icon).is_file());
            windows_shortcuts::sync_shortcuts(&dir, None, &both, &second_exe, RELEASE_AUMID)?;
            assert!(Path::new(&icon1).is_file());
            assert!(legacy.is_file());
            assert_eq!(launch_info(&second_pin)?, launch);
            assert!(!Path::new(&second_icon).exists());
            assert_eq!(
                fs::canonicalize(read_shortcut(&second_pin)?.0)?,
                fs::canonicalize(&second_exe)?
            );
            assert_eq!(Path::new(&read_shortcut(&pinned)?.0), Path::new(&icon1));

            // Dev channel sharing the same app-icons/ directory syncs its own pinned shortcut
            // without touching release shortcuts or release ICO files.
            windows_shortcuts::sync_shortcuts(&dir, Some(ink), &all, &dev_exe, DEV_AUMID)?;
            let (dev_icon1, dev_idx1, dev_aumid1) = read_shortcut(&dev_pinned)?;
            assert_eq!(dev_idx1, 0);
            assert_eq!(dev_aumid1, DEV_AUMID);
            assert_ne!(dev_icon1, icon1);
            assert!(Path::new(&dev_icon1).is_file());
            assert!(
                Path::new(&icon1).is_file(),
                "dev sync must not remove release ICO"
            );

            // Switching dev icon cleans up only dev's stale ICO while preserving release's ICO.
            windows_shortcuts::sync_shortcuts(&dir, Some(gold), &all, &dev_exe, DEV_AUMID)?;
            let (dev_icon2, dev_idx2, dev_aumid2) = read_shortcut(&dev_pinned)?;
            assert_eq!(dev_idx2, 0);
            assert_eq!(dev_aumid2, DEV_AUMID);
            assert_ne!(dev_icon2, dev_icon1);
            assert!(Path::new(&dev_icon2).is_file());
            assert!(!Path::new(&dev_icon1).exists());
            assert!(Path::new(&icon1).is_file());
            assert_eq!(read_shortcut(&matching)?.0, icon1);

            // Re-applying the same icon stays purely read-only even if a shortcut is read-only.
            let mut ro_perms = fs::metadata(&matching)?.permissions();
            ro_perms.set_readonly(true);
            fs::set_permissions(&matching, ro_perms)?;
            windows_shortcuts::sync_shortcuts(&dir, Some(ink), &all, &exe, RELEASE_AUMID)?;
            assert!(Path::new(&icon1).is_file());

            // When one matched shortcut fails to update (read-only), keep the previous ICO on disk
            // so the un-updated shortcut does not end up pointing to a missing file.
            windows_shortcuts::sync_shortcuts(&dir, Some(gold), &all, &exe, RELEASE_AUMID)?;
            let (icon2, idx2, aumid2) = read_shortcut(&matching_desktop)?;
            assert_eq!(idx2, 0);
            assert_eq!(aumid2, RELEASE_AUMID);
            assert_ne!(icon1, icon2);
            assert!(Path::new(&icon2).is_file());
            assert_eq!(read_shortcut(&matching)?.0, icon1);
            assert!(
                Path::new(&icon1).is_file(),
                "stale ICO must be preserved when any shortcut fails to save"
            );

            // Once all shortcuts are writable and succeed, stale release ICOs are cleaned up
            // while dev's active ICO remains intact.
            let mut rw_perms = fs::metadata(&matching)?.permissions();
            #[expect(
                clippy::permissions_set_readonly_false,
                reason = "Windows-only test restores the read-only flag cleared via set_readonly"
            )]
            rw_perms.set_readonly(false);
            fs::set_permissions(&matching, rw_perms)?;
            windows_shortcuts::sync_shortcuts(&dir, Some(gold), &all, &exe, RELEASE_AUMID)?;
            assert_eq!(read_shortcut(&matching)?.0, icon2);
            assert!(!Path::new(&icon1).exists());
            assert!(
                Path::new(&dev_icon2).is_file(),
                "release cleanup must not remove dev ICO"
            );

            let locked = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&pinned)?;
            windows_shortcuts::sync_shortcuts(&dir, None, &all, &exe, RELEASE_AUMID)?;
            assert!(read_shortcut(&matching)?.0.is_empty());
            drop(locked);
            assert_eq!(Path::new(&read_shortcut(&pinned)?.0), Path::new(&icon2));
            assert!(Path::new(&icon2).is_file());

            windows_shortcuts::sync_shortcuts(&dir, None, &all, &exe, RELEASE_AUMID)?;
            let (icon3, idx3, aumid3) = read_shortcut(&matching)?;
            assert_eq!(icon3, "");
            assert_eq!(idx3, 0);
            assert_eq!(aumid3, RELEASE_AUMID);
            assert_eq!(
                fs::canonicalize(read_shortcut(&pinned)?.0)?,
                fs::canonicalize(&exe)?
            );
            assert_eq!(read_shortcut(&matching_desktop)?.0, "");
            assert!(!Path::new(&icon2).exists());
            assert!(
                Path::new(&dev_icon2).is_file(),
                "release reset must not remove dev ICO"
            );
            assert_eq!(read_shortcut(&dev_pinned)?.0, dev_icon2);

            // Reverting dev to default restores dev's shortcut and cleans up dev's ICO.
            windows_shortcuts::sync_shortcuts(&dir, None, &all, &dev_exe, DEV_AUMID)?;
            let (dev_icon3, dev_idx3, dev_aumid3) = read_shortcut(&dev_pinned)?;
            assert_eq!(dev_icon3, "");
            assert_eq!(dev_idx3, 0);
            assert_eq!(dev_aumid3, DEV_AUMID);
            assert!(!Path::new(&dev_icon2).exists());
            Ok(())
        })();
        if should_uninit {
            unsafe { CoUninitialize() };
        }
        result
    }

    #[test]
    #[cfg(windows)]
    fn strips_verbatim_and_unc_prefixes_cleanly() {
        assert_eq!(
            windows_shortcuts::strip_verbatim_prefix(Path::new(r"\\?\C:\Users\demo\maka.exe")),
            r"C:\Users\demo\maka.exe"
        );
        assert_eq!(
            windows_shortcuts::strip_verbatim_prefix(Path::new(
                r"\\?\UNC\fileserver\share\maka\app-icons\taskbar-1.ico"
            )),
            r"\\fileserver\share\maka\app-icons\taskbar-1.ico"
        );
        assert_eq!(
            windows_shortcuts::strip_verbatim_prefix(Path::new(
                r"\\?\unc\fileserver\share\maka.exe"
            )),
            r"\\fileserver\share\maka.exe"
        );
        assert_eq!(
            windows_shortcuts::strip_verbatim_prefix(Path::new(r"C:\Users\demo\maka.exe")),
            r"C:\Users\demo\maka.exe"
        );
    }
}
