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

use super::*;
use crate::preview::{self, ForegroundAuthority, PreviewAuthority, PreviewSubject};
use image::DynamicImage;
use platform_macos::capture::{
    self,
    stream::{Frame, FrameSource, FrameSubscription},
};
use std::sync::{LazyLock, Mutex, Weak};

static SOURCES: LazyLock<Mutex<HashMap<Identity, Weak<Source>>>> = LazyLock::new(Default::default);
pub(super) struct Source {
    pub id: Identity,
    stream: FrameSource,
}
impl Source {
    pub fn for_target(id: Identity) -> Arc<Self> {
        let mut sources = SOURCES.lock().unwrap();
        if let Some(source) = sources.get(&id).and_then(Weak::upgrade) {
            return source;
        }
        sources.retain(|_, source| source.strong_count() != 0);
        let source = Arc::new(Self {
            stream: FrameSource::new(id.target),
            id: id.clone(),
        });
        sources.insert(id, Arc::downgrade(&source));
        source
    }
    pub fn subscribe(&self) -> Option<FrameSubscription> {
        match self.stream.subscribe() {
            Ok(sub) => Some(sub),
            Err(e) => {
                tracing::warn!("ScreenCaptureKit stream unavailable: {e}");
                None
            }
        }
    }
    pub async fn latest(
        &self,
        subscription: &mut Option<FrameSubscription>,
        cancel: &CancellationToken,
        since: Option<Instant>,
    ) -> Result<Option<Arc<Frame>>> {
        if let Some(sub) = subscription {
            let read = async {
                let mut frame = match sub.latest()? {
                    Some(frame) => frame,
                    None => sub.next().await?,
                };
                if let Some(since) = since {
                    let deadline =
                        tokio::time::Instant::from_std(since + Duration::from_millis(150));
                    while frame.timestamp < since {
                        match tokio::time::timeout_at(deadline, sub.next()).await {
                            Ok(next) => frame = next?,
                            Err(_) => break,
                        }
                    }
                }
                Ok::<_, anyhow::Error>(frame)
            };
            let frame = tokio::select! {
                biased;
                _ = cancel.cancelled() => bail!("Capture stopped"),
                result = read => result,
            };
            match frame {
                Ok(frame) => return Ok(Some(frame)),
                Err(error) => {
                    tracing::warn!("Switching to single frame: {error}");
                    *subscription = None
                }
            }
        }
        Ok(None)
    }
    pub fn encode(
        &self,
        frame: Option<Arc<Frame>>,
        rect: Option<[u32; 4]>,
    ) -> Result<(Vec<u8>, u32, u32)> {
        self.id.check()?;
        let mut image = if let Some(f) = frame {
            let crop;
            let raw = if let Some(rect) = rect {
                crop = f.inspect(rect)?;
                &crop
            } else {
                &f.image
            };
            DynamicImage::ImageRgb8(image::RgbImage::from_fn(raw.width, raw.height, |x, y| {
                let i = ((y * raw.width + x) * 4) as usize;
                image::Rgb([raw.rgba[i], raw.rgba[i + 1], raw.rgba[i + 2]])
            }))
        } else {
            let bytes = match self.id.target {
                FrameTarget::Window(id) => capture::screenshot_window_bytes(id)?,
                FrameTarget::Display(_) => capture::screenshot_display_bytes()?,
            };
            let bounds = self.id.target.bounds()?;
            let mut img = image::load_from_memory(&bytes)?.resize_exact(
                bounds.width.round() as u32,
                bounds.height.round() as u32,
                image::imageops::FilterType::Triangle,
            );
            if let Some([x, y, w, h]) = rect {
                ensure!(
                    w > 0
                        && h > 0
                        && x.checked_add(w).is_some_and(|r| r <= img.width())
                        && y.checked_add(h).is_some_and(|b| b <= img.height()),
                    "crop outside target"
                );
                img = img.crop_imm(x, y, w, h);
            }
            img
        };
        // Overlay any open popup/context menu windows owned by the same PID so dropdowns and right-click menus stay visible.
        if rect.is_none()
            && matches!(self.id.target, FrameTarget::Window(_))
            && self.id.pid != 0
            && let Ok(win_bounds) = self.id.target.bounds()
        {
            let menus = platform_macos::windows::open_menu_windows(self.id.pid);
            if !menus.is_empty() {
                let mut canvas = image.to_rgba8();
                let sx = if win_bounds.width > 0.0 {
                    canvas.width() as f64 / win_bounds.width
                } else {
                    1.0
                };
                let sy = if win_bounds.height > 0.0 {
                    canvas.height() as f64 / win_bounds.height
                } else {
                    1.0
                };
                for menu in menus {
                    let Ok(bytes) = capture::screenshot_window_bytes(menu.window_id) else {
                        continue;
                    };
                    let Ok(m_img) = image::load_from_memory(&bytes) else {
                        continue;
                    };
                    let target_w = (menu.bounds.width * sx).round().max(1.0) as u32;
                    let target_h = (menu.bounds.height * sy).round().max(1.0) as u32;
                    let m_rgba = m_img
                        .resize_exact(target_w, target_h, image::imageops::FilterType::Triangle)
                        .to_rgba8();
                    let ox = ((menu.bounds.x - win_bounds.x) * sx).round() as i64;
                    let oy = ((menu.bounds.y - win_bounds.y) * sy).round() as i64;
                    image::imageops::overlay(&mut canvas, &m_rgba, ox, oy);
                }
                image = DynamicImage::ImageRgba8(canvas);
            }
        }
        self.id.check()?;
        let image = image.into_rgb8();
        let mut bytes = Vec::new();
        let qualities: &[u8] = if rect.is_some() {
            &[88]
        } else {
            &[75, 50, 20, 10]
        };
        for &quality in qualities {
            bytes.clear();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
                .encode_image(&image)?;
            if bytes.len() <= 110 * 1024 {
                break;
            }
        }
        Ok((bytes, image.width(), image.height()))
    }
}
pub(super) struct Window(pub Arc<Source>);
impl preview::Capture for Window {
    fn updates(&self) -> Option<preview::Updates> {
        let stream = self.0.subscribe()?;
        Some(Box::pin(futures_util::stream::try_unfold(
            stream,
            |mut sub| async move {
                sub.next().await.map_err(failed)?;
                Ok(Some(((), sub)))
            },
        )))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn same_source(&self, other: &dyn preview::Capture) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|o| o.0.id == self.0.id)
    }
    fn authorize(
        &self,
        a: Arc<dyn PreviewAuthority>,
        stop: CancellationToken,
    ) -> crate::AuthorizationFuture {
        let id = self.0.id.clone();
        Box::pin(async move {
            a.authorize(PreviewSubject::Native, stop).await?;
            tokio::task::spawn_blocking(move || id.check())
                .await
                .map_err(failed)?
                .map_err(failed)
        })
    }
    fn capture(
        &self,
        a: Arc<dyn PreviewAuthority>,
        stop: CancellationToken,
    ) -> preview::CaptureFuture {
        let source = self.0.clone();
        Box::pin(async move {
            a.authorize(PreviewSubject::Native, stop.clone()).await?;
            let mut stream = source.subscribe();
            let frame = source
                .latest(&mut stream, &stop, None)
                .await
                .map_err(failed)?;
            let (bytes, _, _) = tokio::task::spawn_blocking(move || source.encode(frame, None))
                .await
                .map_err(failed)?
                .map_err(failed)?;
            a.authorize(PreviewSubject::Native, stop).await?;
            preview::normalize(bytes).await
        })
    }
    fn present(
        &self,
        a: Arc<dyn ForegroundAuthority>,
        _: preview::PresentationArea,
        stop: CancellationToken,
    ) -> preview::PresentationFuture {
        let id = self.0.id.clone();
        Box::pin(async move {
            a.authorize(PreviewSubject::Native, stop.clone()).await?;
            tokio::task::spawn_blocking(move || {
                id.check().map_err(failed)?;
                if stop.is_cancelled() {
                    return Err(failed("Window presentation stopped"));
                }
                if let FrameTarget::Window(window) = id.target
                    && !ax::raise_exact_window_of_pid(id.pid, window)
                {
                    return Err(failed("Window could not be raised"));
                }
                Ok(preview::PresentationResult::Requested {
                    details: json!({"pid":id.pid}),
                })
            })
            .await
            .map_err(failed)?
        })
    }
}
