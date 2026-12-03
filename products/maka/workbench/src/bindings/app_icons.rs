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

pub async fn run<T: Send + 'static>(
    this: Instance<ApplicationHost>,
    data_dir: Option<PathBuf>,
    operation: impl FnOnce(PathBuf) -> Result<T, Error> + Send + 'static,
) -> Result<T, String> {
    let owner = this.with(|host| host.owner.clone());
    drop(this);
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

#[cfg(any(target_os = "macos", test))]
fn fallback_png<'a>(
    built_ins: &[(&str, &'a [u8], &'a [u8])],
) -> Result<std::borrow::Cow<'a, [u8]>, Error> {
    built_ins
        .iter()
        .find(|(name, _, _)| *name == FALLBACK_ID)
        .map(|(_, png, _)| std::borrow::Cow::Borrowed(*png))
        .ok_or_else(|| format!("Missing built-in app icon {FALLBACK_ID}").into())
}

#[cfg(any(target_os = "macos", test))]
fn resolve_dock_png<'a>(
    built_ins: &[(&str, &'a [u8], &'a [u8])],
    dir: &Path,
    id: &str,
) -> Result<std::borrow::Cow<'a, [u8]>, Error> {
    if let Some((_, png, _)) = built_ins.iter().find(|(name, _, _)| *name == id) {
        return Ok(std::borrow::Cow::Borrowed(*png));
    }
    match custom_path(dir, id) {
        Ok(path) => match read_capped(&path).and_then(|bytes| {
            decode(&bytes)?;
            Ok(bytes)
        }) {
            Ok(bytes) => Ok(std::borrow::Cow::Owned(bytes)),
            Err(error) => {
                eprintln!(
                    "maka-workbench: falling back to {FALLBACK_ID} for app icon {id}: {error}"
                );
                fallback_png(built_ins)
            }
        },
        Err(error) if id.starts_with("custom:") => Err(error),
        Err(_) => {
            eprintln!("maka-workbench: falling back to {FALLBACK_ID} for unknown app icon {id}");
            fallback_png(built_ins)
        }
    }
}

pub async fn apply(
    this: Instance<ApplicationHost>,
    data_dir: Option<PathBuf>,
    id: String,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use objc2::{AnyThread, MainThreadMarker};
        use objc2_app_kit::{NSApplication, NSImage};
        use objc2_foundation::NSData;
        use std::borrow::Cow;

        let png = match BUILT_INS.iter().find(|(name, _, _)| *name == id) {
            Some((_, png, _)) => Cow::Borrowed(*png),
            None => {
                run(this, data_dir, move |dir| {
                    resolve_dock_png(BUILT_INS, &dir, &id)
                })
                .await?
            }
        };
        run_on_main_thread(move || {
            let main = MainThreadMarker::new().ok_or("Dock icon requires the main thread")?;
            let icon = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&png))
                .ok_or("Could not load Dock icon")?;
            // SAFETY: AppKit receives a non-null image on the main thread.
            unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&icon)) };
            Ok(())
        })
        .await
        .map_err(|error| error.to_string())?
    }
    #[cfg(windows)]
    {
        // Sky is the geometric mark embedded in the Windows executable.
        let png = if id.starts_with("custom:") {
            let thumb = run(this, data_dir, move |dir| {
                thumbnail(&custom_path(&dir, &id)?)
            })
            .await?;
            Some(std::borrow::Cow::Owned(thumb))
        } else {
            BUILT_INS
                .iter()
                .find(|(name, _, _)| *name == id && *name != FALLBACK_ID)
                .map(|(_, art, _)| std::borrow::Cow::Borrowed(*art))
        };
        run_on_main_thread(move || {
            nsh_platform_windows::set_application_icon(png.as_deref())
                .map_err(|err| err.to_string())
        })
        .await
        .map_err(|err| err.to_string())?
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
            resolve_dock_png(built_ins, &dir, "ink")?.as_ref(),
            b"ink-png"
        );

        let valid_id = "custom:00112233445566778899aabbccddeeff";
        let valid_path = custom_path(&dir, valid_id)?;
        RgbImage::new(128, 128).save_with_format(&valid_path, ImageFormat::Png)?;
        let valid_bytes = fs::read(&valid_path)?;
        assert_eq!(
            resolve_dock_png(built_ins, &dir, valid_id)?.as_ref(),
            valid_bytes.as_slice()
        );

        let missing_id = "custom:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(
            resolve_dock_png(built_ins, &dir, missing_id)?.as_ref(),
            b"sky-png"
        );

        let corrupt_id = "custom:00000000000000000000000000000000";
        fs::write(custom_path(&dir, corrupt_id)?, b"corrupt")?;
        assert_eq!(
            resolve_dock_png(built_ins, &dir, corrupt_id)?.as_ref(),
            b"sky-png"
        );

        let oversized_id = "custom:ffffffffffffffffffffffffffffffff";
        fs::File::create(custom_path(&dir, oversized_id)?)?.set_len(MAX_BYTES + 1)?;
        assert_eq!(
            resolve_dock_png(built_ins, &dir, oversized_id)?.as_ref(),
            b"sky-png"
        );

        assert_eq!(
            resolve_dock_png(built_ins, &dir, "retired-preset")?.as_ref(),
            b"sky-png"
        );
        assert!(resolve_dock_png(built_ins, &dir, "custom:../input").is_err());
        Ok(())
    }

    #[test]
    #[cfg(any(target_os = "macos", windows))]
    fn ships_the_official_app_icon_catalog_with_thumbnails() -> Result<(), Error> {
        let tmp = tempfile::tempdir()?;
        let icons = list(&tmp.path().join("empty"))?;
        assert_eq!(icons.len(), 40);
        assert_eq!(icons[0].id, "default");
        for (_, art, thumb) in BUILT_INS {
            let native = if cfg!(windows) { 96 } else { 1024 };
            assert_eq!(image::load_from_memory(art)?.dimensions(), (native, native));
            assert_eq!(image::load_from_memory(thumb)?.dimensions(), (96, 96));
        }
        let sky = BUILT_INS
            .iter()
            .find(|(id, _, _)| *id == FALLBACK_ID)
            .map(|(_, art, _)| *art)
            .unwrap();
        assert_eq!(
            resolve_dock_png(
                BUILT_INS,
                &tmp.path().join("empty"),
                "custom:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            )?
            .as_ref(),
            sky
        );
        Ok(())
    }
}
