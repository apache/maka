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

use crate::{ConfigError, ConfigurationStore, Result, TransactionMode};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, Limits,
    codecs::{gif::GifDecoder, jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder},
};
use maka_agent_facts::configuration::policy::{
    BakaAppearance, BakaAvatar, RuntimePolicyMutationResult, RuntimePolicySnapshot,
};
use rusqlite::OptionalExtension;
use std::io::Cursor;

const MAX_ASSET_BYTES: usize = 1024 * 1024;
const MAX_DIMENSION: u32 = 2048;
const MAX_FRAMES: usize = 256;
const MAX_ANIMATION_PIXELS: u64 = 16 * 1024 * 1024;

impl ConfigurationStore {
    pub async fn assistant_preferences(&self) -> Result<(RuntimePolicySnapshot, BakaAppearance)> {
        self.transaction(TransactionMode::Deferred, |connection| {
            let snapshot = super::read(connection)?;
            let document: Option<String> = connection
                .query_row(
                    "SELECT document FROM baka_appearance WHERE singleton=1",
                    [],
                    |row| row.get(0),
                )
                .optional()?;
            let appearance = match document {
                Some(document) => serde_json::from_str(&document)?,
                None => BakaAppearance::default(),
            };
            Ok((snapshot, appearance))
        })
        .await
    }

    pub async fn set_baka_appearance(
        &self,
        expected_revision: u64,
        value: BakaAppearance,
    ) -> Result<RuntimePolicyMutationResult> {
        let document = tokio::task::spawn_blocking(move || encode(value))
            .await
            .map_err(std::io::Error::other)??;
        self.commit_policy(move |connection| {
            let result = super::update(connection, expected_revision, |_| {})?;
            if matches!(result, RuntimePolicyMutationResult::Committed { .. }) {
                connection.execute(
                    "INSERT INTO baka_appearance(singleton, document) VALUES(1, ?1)
                     ON CONFLICT(singleton) DO UPDATE SET document=excluded.document",
                    [document],
                )?;
            }
            Ok(result)
        })
        .await
    }
}

fn encode(mut value: BakaAppearance) -> Result<String> {
    if let Some(name) = &value.display_name {
        let trimmed = name.trim();
        if name.chars().any(char::is_control) || trimmed.chars().count() > 64 {
            return Err(ConfigError::Invalid("invalid Baka display name".into()));
        }
        value.display_name = (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    if let BakaAvatar::Custom {
        default_asset,
        working_asset,
        waiting_asset,
        error_asset,
    } = &value.avatar
    {
        for asset in std::iter::once(default_asset)
            .chain(working_asset)
            .chain(waiting_asset)
            .chain(error_asset)
        {
            validate_asset(asset).map_err(|error| ConfigError::Invalid(error.to_string()))?;
        }
    }
    Ok(serde_json::to_string(&value)?)
}

fn validate_asset(asset: &str) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let (mime, encoded) = asset
        .strip_prefix("data:")
        .and_then(|data| data.split_once(";base64,"))
        .ok_or("expected a base64 image data URI")?;
    if encoded.len() > MAX_ASSET_BYTES.div_ceil(3) * 4 {
        return Err("avatar exceeds 1 MiB".into());
    }
    let bytes = STANDARD.decode(encoded)?;
    if bytes.len() > MAX_ASSET_BYTES {
        return Err("avatar exceeds 1 MiB".into());
    }
    let format = image::guess_format(&bytes)?;
    if mime != format.to_mime_type() {
        return Err("avatar format does not match the data URI".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let input = Cursor::new(&bytes);
    let frames = match format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(input)?;
            decoder.set_limits(limits)?;
            decoder.into_frames()
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(input)?;
            decoder.set_limits(limits)?;
            if !decoder.has_animation() {
                DynamicImage::from_decoder(decoder)?;
                return Ok(());
            }
            decoder.into_frames()
        }
        ImageFormat::Png => {
            let decoder = PngDecoder::with_limits(input, limits)?;
            if !decoder.is_apng()? {
                DynamicImage::from_decoder(decoder)?;
                return Ok(());
            }
            decoder.apng()?.into_frames()
        }
        ImageFormat::Jpeg => {
            let mut decoder = JpegDecoder::new(input)?;
            decoder.set_limits(limits)?;
            DynamicImage::from_decoder(decoder)?;
            return Ok(());
        }
        _ => return Err("unsupported avatar format".into()),
    };
    let mut pixels = 0;
    for (index, frame) in frames.enumerate() {
        let frame = frame?;
        let (width, height) = frame.buffer().dimensions();
        pixels += u64::from(width) * u64::from(height);
        if index >= MAX_FRAMES || pixels > MAX_ANIMATION_PIXELS {
            return Err("avatar animation exceeds frame budget".into());
        }
    }
    if pixels == 0 {
        return Err("avatar contains no frames".into());
    }
    Ok(())
}
