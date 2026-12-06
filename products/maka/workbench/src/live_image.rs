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

//! A latest-frame image preview over NSH's native image renderer.

use base64::Engine as _;
use nsh_core::{
    ResizeMode,
    element::ImageSrc,
    geometry::{DevicePixels, Size},
    image::Natural,
    prelude::*,
};

const MAX_FRAME_BYTES: usize = 8 << 20;
const MAX_FRAME_PIXELS: u64 = 16 << 20;

#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub(crate) struct LiveImageFrame {
    pub mime_type: String,
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Props)]
pub(crate) struct LiveImageProps {
    #[prop(default)]
    pub frame: Prop<Option<LiveImageFrame>>,
}

#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub(crate) struct LiveImageError {
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, JsObject)]
pub(crate) struct LiveImageLoad {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Event)]
pub(crate) enum LiveImageEvent {
    #[args(event)]
    Load(LiveImageLoad),
    #[args(event)]
    Error(LiveImageError),
}

/// Setting `frame` to null clears the preview; unmounting disposes it.
/// This is a JPEG/PNG live image preview, not a video decoder.
#[component]
pub(crate) fn LiveImage(props: LiveImageProps, cx: Scope<LiveImageEvent>) -> impl IntoElement {
    let source = signal(None::<ImageSrc>);
    effect(move || {
        let next = props.frame.get().map(frame_source).transpose();
        match next {
            Ok(next) => source.set(next),
            Err(message) => {
                source.set(None);
                cx.emit(LiveImageEvent::Error(LiveImageError { message }));
            }
        }
    });
    // The caller keys the owner by immutable source generation. Within it,
    // Load means a valid frame decoded, not necessarily the latest frame.
    image(move || source.get().unwrap_or_else(|| ImageSrc::from("")))
        .size_full()
        .object_fit(ResizeMode::Contain)
        .fade_duration(0.0)
        .retain_previous(true)
        .on_load(move |size: &Size<DevicePixels>| {
            if source.get().is_some() {
                cx.emit(LiveImageEvent::Load(LiveImageLoad {
                    width: size.width.0 as u32,
                    height: size.height.0 as u32,
                }));
            }
        })
        .on_error(move |message: &str| {
            cx.emit(LiveImageEvent::Error(LiveImageError {
                message: message.to_owned(),
            }));
        })
}

fn frame_source(frame: LiveImageFrame) -> Result<ImageSrc, String> {
    if frame.width == 0
        || frame.height == 0
        || frame.width > 8192
        || frame.height > 8192
        || u64::from(frame.width) * u64::from(frame.height) > MAX_FRAME_PIXELS
    {
        return Err("live image frame dimensions exceed the preview limit".into());
    }
    if frame.data_base64.len() > MAX_FRAME_BYTES.div_ceil(3) * 4 {
        return Err("live image frame exceeds 8 MiB".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&frame.data_base64)
        .map_err(|e| format!("invalid live image base64: {e}"))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err("live image frame exceeds 8 MiB".into());
    }
    match frame.mime_type.as_str() {
        "image/jpeg" if bytes.starts_with(&[0xff, 0xd8, 0xff]) => {}
        "image/png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {
            // APNG would multiply the decoded memory by its frame count.
            let mut rest = &bytes[8..];
            while !rest.is_empty() {
                if rest.len() < 12 {
                    return Err("truncated live PNG chunk".into());
                }
                let len = u32::from_be_bytes(rest[..4].try_into().expect("four bytes")) as usize;
                if &rest[4..8] == b"acTL" {
                    return Err("animated PNG is not a live image frame".into());
                }
                let end = len
                    .checked_add(12)
                    .filter(|end| *end <= rest.len())
                    .ok_or("truncated live PNG chunk")?;
                rest = &rest[end..];
            }
        }
        _ => {
            return Err("live image frame must contain JPEG or PNG bytes matching mimeType".into());
        }
    }
    if Natural::of(&bytes) != Some(Natural::Pixels(frame.width, frame.height)) {
        return Err("live image dimensions do not match its encoded header".into());
    }
    Ok(ImageSrc::live_frame(&frame.mime_type, bytes.into()))
}
