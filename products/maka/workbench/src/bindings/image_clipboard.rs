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

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use std::io::Cursor;

const MAX_SIDE: u32 = 16_384;
const MAX_PIXEL_BYTES: u64 = 64 * 1024 * 1024;

// The pasteboard can change while the Agent reads the file or a worker encodes it.
pub(super) fn change_count() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        Some(objc2_app_kit::NSPasteboard::generalPasteboard().changeCount() as u64)
    }
    #[cfg(windows)]
    {
        clipboard_win::raw::seq_num().map(|value| u64::from(value.get()))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

// Windows requires PNG. Decode the original capture, not the scaled viewer thumbnail.
pub(super) fn png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("Identify clipboard image: {e}"))?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)
    ) {
        return Err("Unsupported clipboard image format".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_PIXEL_BYTES);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("Open clipboard image: {e}"))?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXEL_BYTES / 4
        || decoder.total_bytes() > MAX_PIXEL_BYTES
    {
        return Err("Image is too large to copy".into());
    }
    let orientation = decoder
        .orientation()
        .map_err(|e| format!("Read image orientation: {e}"))?;
    let mut image =
        DynamicImage::from_decoder(decoder).map_err(|e| format!("Decode clipboard image: {e}"))?;
    image.apply_orientation(orientation);
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("Encode clipboard PNG: {e}"))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_png_preserves_the_decoded_pixels_of_each_preview_format() {
        let image =
            image::RgbImage::from_fn(7, 3, |x, y| image::Rgb([x as u8 * 40, y as u8 * 80, 60]));
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::WebP,
        ] {
            let mut source = Cursor::new(Vec::new());
            image.write_to(&mut source, format).unwrap();
            let source = source.into_inner();
            let expected = image::load_from_memory_with_format(&source, format).unwrap();
            let result =
                image::load_from_memory_with_format(&png(&source).unwrap(), ImageFormat::Png)
                    .unwrap();
            assert_eq!(result.to_rgba8(), expected.to_rgba8(), "{format:?}");
        }
    }

    #[test]
    fn clipboard_preserves_transparency() {
        let source =
            image::RgbaImage::from_fn(3, 1, |x, _| image::Rgba([5, 10, 20, (x * 127) as u8]));
        let mut bytes = Cursor::new(Vec::new());
        source.write_to(&mut bytes, ImageFormat::Png).unwrap();
        let result = image::load_from_memory(&png(bytes.get_ref()).unwrap()).unwrap();
        assert_eq!(result.to_rgba8(), source);
    }

    #[test]
    fn clipboard_rejects_unreadable_and_oversized_images() {
        assert!(png(b"not an image").is_err());
        let mut bytes = Cursor::new(Vec::new());
        image::GrayImage::new(MAX_SIDE + 1, 1)
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        assert!(png(bytes.get_ref()).is_err());
    }
}
