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

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{
    DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits,
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    imageops::FilterType,
    metadata::Orientation,
};
use maka_agent_facts::{
    artifact::{Artifact, ArtifactKind, ArtifactSource, content_digest, upload_artifact_id},
    durable::RunOwner,
    room::{is_valid_room_avatar_id, room_avatar_id},
};
use maka_agent_state::artifacts::{PreparedUpload, SessionScope, Upload};
use std::{
    collections::{HashMap, VecDeque},
    io::Cursor,
    sync::{Arc, Mutex},
};

pub(crate) const MAX_AVATAR_UPLOAD_BYTES: usize = 5 * 1024 * 1024;
pub(crate) const AVATAR_DIMENSION: u32 = 256;
const MAX_SOURCE_DIMENSION: u32 = 8192;
const MAX_SOURCE_PIXELS: u64 = 32_000_000;
const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;
const JPEG_QUALITY: u8 = 85;
const AVATAR_CACHE_MAX_ENTRIES: usize = 128;
const AVATAR_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct NormalizedAvatar {
    pub avatar_id: String,
    pub mime_type: &'static str,
    pub ext: &'static str,
    pub bytes: Vec<u8>,
}

pub(crate) fn decode_avatar_base64(data_base64: &str) -> Result<Vec<u8>, String> {
    let trimmed = data_base64.trim();
    if trimmed.is_empty() {
        return Err("Avatar image payload is empty".into());
    }
    let max_b64_len = (MAX_AVATAR_UPLOAD_BYTES / 3 + 2) * 4;
    if trimmed.len() > max_b64_len {
        return Err("Avatar image exceeds 5 MiB limit".into());
    }
    let bytes = STANDARD
        .decode(trimmed)
        .map_err(|_| "Invalid base64 avatar image payload")?;
    if bytes.is_empty() {
        return Err("Avatar image payload is empty".into());
    }
    if bytes.len() > MAX_AVATAR_UPLOAD_BYTES {
        return Err("Avatar image exceeds 5 MiB limit".into());
    }
    Ok(bytes)
}

pub(crate) fn normalize_room_avatar(raw: &[u8]) -> Result<NormalizedAvatar, String> {
    if raw.is_empty() {
        return Err("Avatar image payload is empty".into());
    }
    if raw.len() > MAX_AVATAR_UPLOAD_BYTES {
        return Err("Avatar image exceeds 5 MiB limit".into());
    }
    let format = image::guess_format(raw).map_err(|_| "Unsupported avatar image format")?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err("Avatar must be a PNG, JPEG, or WebP image".into());
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);

    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    reader.limits(limits.clone());
    let mut decoder = reader
        .into_decoder()
        .map_err(|_| "Invalid or unsupported avatar image")?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > MAX_SOURCE_DIMENSION
        || height > MAX_SOURCE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS
    {
        return Err("Avatar image dimensions exceed allowed limits".into());
    }
    // image's decoder limits only bound internal scratch buffers, not the final
    // pixel buffer allocated by DynamicImage::from_decoder for high bit-depth PNGs.
    limits
        .reserve(decoder.total_bytes())
        .map_err(|_| "Avatar image exceeds decode memory budget")?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img =
        DynamicImage::from_decoder(decoder).map_err(|_| "Failed to decode avatar image")?;
    img.apply_orientation(orientation);

    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    let cropped = if w != h {
        img.crop_imm((w - side) / 2, (h - side) / 2, side, side)
    } else {
        img
    };
    let square = if side != AVATAR_DIMENSION {
        cropped.resize_exact(AVATAR_DIMENSION, AVATAR_DIMENSION, FilterType::Lanczos3)
    } else {
        cropped
    };

    let rgba = square.to_rgba8();
    let has_alpha = rgba.pixels().any(|p| p.0[3] < 255);
    let mut out = Vec::new();
    let (mime_type, ext) = if has_alpha {
        let encoder = PngEncoder::new(&mut out);
        rgba.write_with_encoder(encoder)
            .map_err(|_| "Failed to encode avatar PNG")?;
        ("image/png", "png")
    } else {
        let rgb = DynamicImage::ImageRgba8(rgba).to_rgb8();
        let encoder = JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
        rgb.write_with_encoder(encoder)
            .map_err(|_| "Failed to encode avatar JPEG")?;
        ("image/jpeg", "jpg")
    };

    let avatar_id = room_avatar_id(&out);
    Ok(NormalizedAvatar {
        avatar_id,
        mime_type,
        ext,
        bytes: out,
    })
}

pub(crate) fn prepare_avatar_upload(
    owner: RunOwner,
    room_session: String,
    normalized: NormalizedAvatar,
    created_at: u64,
) -> Result<(String, PreparedUpload), String> {
    let avatar_id = normalized.avatar_id;
    if !is_valid_room_avatar_id(&avatar_id) {
        return Err("Invalid Room avatar identifier".into());
    }
    let artifact_id = upload_artifact_id(&room_session, &avatar_id);
    let artifact = Artifact {
        id: artifact_id,
        session_id: room_session.clone(),
        turn_id: format!("upload_{avatar_id}"),
        created_at,
        name: format!("{avatar_id}.{}", normalized.ext),
        kind: ArtifactKind::Image,
        size_bytes: normalized.bytes.len() as u64,
        mime_type: Some(normalized.mime_type.to_owned()),
        summary: Some(content_digest(&normalized.bytes)),
        source: ArtifactSource::UserUpload,
    };
    let prepared = Upload::new(
        SessionScope {
            owner,
            session: room_session,
        },
        avatar_id.clone(),
        avatar_id.clone(),
        artifact,
        normalized.bytes,
    )
    .prepare_statement()
    .map_err(|e| e.to_string())?;
    Ok((avatar_id, prepared))
}

#[derive(Default)]
struct AvatarCacheState {
    entries: HashMap<String, (String, Arc<Vec<u8>>)>,
    order: VecDeque<String>,
    total_bytes: usize,
}

#[derive(Default)]
pub(crate) struct AvatarCache {
    state: Mutex<AvatarCacheState>,
}

impl AvatarCache {
    pub(crate) fn get(&self, avatar_id: &str) -> Option<(String, Arc<Vec<u8>>)> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.get(avatar_id).cloned()
    }

    pub(crate) fn insert(&self, avatar_id: String, mime_type: String, bytes: Arc<Vec<u8>>) {
        let len = bytes.len();
        if len > AVATAR_CACHE_MAX_BYTES {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.entries.contains_key(&avatar_id) {
            return;
        }
        while guard.entries.len() >= AVATAR_CACHE_MAX_ENTRIES
            || guard.total_bytes.saturating_add(len) > AVATAR_CACHE_MAX_BYTES
        {
            let Some(oldest) = guard.order.pop_front() else {
                break;
            };
            if let Some((_, removed)) = guard.entries.remove(&oldest) {
                guard.total_bytes = guard.total_bytes.saturating_sub(removed.len());
            }
        }
        guard.total_bytes = guard.total_bytes.saturating_add(len);
        guard.order.push_back(avatar_id.clone());
        guard.entries.insert(avatar_id, (mime_type, bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn normalizes_opaque_non_square_png_to_256_jpeg() {
        let img = ImageBuffer::from_fn(400, 200, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        });
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();

        let normalized = normalize_room_avatar(&png).unwrap();
        assert_eq!(normalized.mime_type, "image/jpeg");
        assert_eq!(normalized.ext, "jpg");
        assert!(is_valid_room_avatar_id(&normalized.avatar_id));
        let decoded = image::load_from_memory(&normalized.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (256, 256));
    }

    #[test]
    fn preserves_transparency_as_256_png() {
        let img = ImageBuffer::from_fn(128, 256, |_, y| {
            if y < 128 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        });
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();

        let normalized = normalize_room_avatar(&png).unwrap();
        assert_eq!(normalized.mime_type, "image/png");
        assert_eq!(normalized.ext, "png");
        let decoded = image::load_from_memory(&normalized.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (256, 256));
    }

    #[test]
    fn rejects_non_image_and_oversized_payloads() {
        assert!(normalize_room_avatar(b"not an image at all").is_err());
        assert!(normalize_room_avatar(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
        let oversized = vec![0u8; MAX_AVATAR_UPLOAD_BYTES + 1];
        assert!(
            normalize_room_avatar(&oversized)
                .unwrap_err()
                .contains("5 MiB")
        );
        assert!(decode_avatar_base64("").is_err());
    }

    #[test]
    fn rejects_high_bit_depth_png_exceeding_decode_output_budget() {
        use image::{
            ExtendedColorType, ImageEncoder,
            codecs::png::{CompressionType, FilterType as PngFilterType},
        };
        let w = 4100u32;
        let h = 4100u32;
        let raw_pixels = vec![0u8; (w as usize) * (h as usize) * 8];
        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new_with_quality(
            &mut png_bytes,
            CompressionType::Fast,
            PngFilterType::NoFilter,
        );
        encoder
            .write_image(&raw_pixels, w, h, ExtendedColorType::Rgba16)
            .unwrap();
        assert!(png_bytes.len() < MAX_AVATAR_UPLOAD_BYTES);
        let err = normalize_room_avatar(&png_bytes).unwrap_err();
        assert!(
            err.contains("memory budget") || err.contains("limits"),
            "unexpected error: {err}"
        );
    }
}
