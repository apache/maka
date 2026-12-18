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

use std::{cell::RefCell, rc::Rc};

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

#[derive(Clone, Debug)]
struct LiveSlot {
    id: u64,
    src: ImageSrc,
}

impl PartialEq for LiveSlot {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(Default)]
struct LiveImageState {
    next_id: u64,
    shown: Option<LiveSlot>,
    pending: Option<LiveSlot>,
}

impl LiveImageState {
    fn push(&mut self, src: ImageSrc) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.pending = Some(LiveSlot { id, src });
        id
    }

    fn clear(&mut self) {
        self.shown = None;
        self.pending = None;
    }

    fn on_load(&mut self, id: u64) -> bool {
        if self.pending.as_ref().is_some_and(|slot| slot.id == id) {
            self.shown = self.pending.take();
            true
        } else {
            self.pending.is_none() && self.shown.as_ref().is_some_and(|slot| slot.id == id)
        }
    }

    fn on_error(&mut self, id: u64) -> bool {
        if self.pending.as_ref().is_some_and(|slot| slot.id == id)
            || (self.pending.is_none() && self.shown.as_ref().is_some_and(|slot| slot.id == id))
        {
            self.clear();
            true
        } else {
            if self.shown.as_ref().is_some_and(|slot| slot.id == id) {
                self.shown = None;
            }
            false
        }
    }

    fn snapshot(&self) -> (Option<u64>, Vec<LiveSlot>) {
        let mut out = Vec::with_capacity(2);
        if let Some(slot) = &self.shown {
            out.push(slot.clone());
        }
        if let Some(slot) = &self.pending {
            out.push(slot.clone());
        }
        (self.shown.as_ref().map(|slot| slot.id), out)
    }
}

/// Setting `frame` to null clears the preview; unmounting disposes it.
/// This is a JPEG/PNG live image preview, not a video decoder.
#[component]
pub(crate) fn LiveImage(props: LiveImageProps, cx: Scope<LiveImageEvent>) -> impl IntoElement {
    let state = Rc::new(RefCell::new(LiveImageState::default()));
    let entries = signal(Vec::<LiveSlot>::new());
    let shown_id = signal(None::<u64>);

    let sync = move |next_shown: Option<u64>, next_entries: Vec<LiveSlot>| {
        batch(|| {
            shown_id.set(next_shown);
            entries.set(next_entries);
        });
    };

    {
        let state = state.clone();
        effect(move || {
            let next = props.frame.get().map(frame_source).transpose();
            match next {
                Ok(Some(src)) => {
                    let (next_shown, next_entries) = {
                        let mut st = state.borrow_mut();
                        st.push(src);
                        st.snapshot()
                    };
                    sync(next_shown, next_entries);
                }
                Ok(None) => {
                    let (next_shown, next_entries) = {
                        let mut st = state.borrow_mut();
                        st.clear();
                        st.snapshot()
                    };
                    sync(next_shown, next_entries);
                }
                Err(message) => {
                    let (next_shown, next_entries) = {
                        let mut st = state.borrow_mut();
                        st.clear();
                        st.snapshot()
                    };
                    sync(next_shown, next_entries);
                    cx.emit(LiveImageEvent::Error(LiveImageError { message }));
                }
            }
        });
    }

    view().size_full().relative().overflow_hidden().child(each(
        entries,
        |slot| slot.id,
        move |slot, _| {
            let slot = slot.get_untracked();
            let id = slot.id;
            let state_load = state.clone();
            let state_err = state.clone();
            image(slot.src)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ResizeMode::Contain)
                .fade_duration(0.0)
                .pointer_events(nsh_core::PointerEvents::None)
                .opacity(move || {
                    if shown_id.get() == Some(id) {
                        1.0_f32
                    } else {
                        0.0_f32
                    }
                })
                .on_load(move |size: &Size<DevicePixels>| {
                    let update = {
                        let mut st = state_load.borrow_mut();
                        st.on_load(id).then(|| st.snapshot())
                    };
                    if let Some((next_shown, next_entries)) = update {
                        sync(next_shown, next_entries);
                        cx.emit(LiveImageEvent::Load(LiveImageLoad {
                            width: size.width.0 as u32,
                            height: size.height.0 as u32,
                        }));
                    }
                })
                .on_error(move |message: &str| {
                    let (emit, update) = {
                        let mut st = state_err.borrow_mut();
                        let had_shown = st.shown.as_ref().map(|slot| slot.id);
                        let emit = st.on_error(id);
                        let changed = emit || st.shown.as_ref().map(|slot| slot.id) != had_shown;
                        (emit, changed.then(|| st.snapshot()))
                    };
                    if let Some((next_shown, next_entries)) = update {
                        sync(next_shown, next_entries);
                    }
                    if emit {
                        cx.emit(LiveImageEvent::Error(LiveImageError {
                            message: message.to_owned(),
                        }));
                    }
                })
        },
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_src(tag: &'static str) -> ImageSrc {
        ImageSrc::from(tag)
    }

    fn slot_ids(state: &LiveImageState) -> Vec<u64> {
        state.snapshot().1.into_iter().map(|s| s.id).collect()
    }

    #[test]
    fn superseded_candidate_callbacks_do_not_clobber_shown_or_current_candidate() {
        let mut state = LiveImageState::default();
        let a = state.push(dummy_src("a"));
        assert!(state.on_load(a));
        assert_eq!(state.snapshot().0, Some(a));
        assert_eq!(slot_ids(&state), vec![a]);

        let b = state.push(dummy_src("b"));
        let c = state.push(dummy_src("c"));
        assert_eq!(slot_ids(&state), vec![a, c]);

        // Late callbacks from superseded frame B must not promote C, clear A, or fail C.
        assert!(!state.on_load(b));
        assert_eq!(state.snapshot().0, Some(a));
        assert_eq!(slot_ids(&state), vec![a, c]);

        assert!(!state.on_error(b));
        assert_eq!(state.snapshot().0, Some(a));
        assert_eq!(slot_ids(&state), vec![a, c]);

        // Once C loads, it replaces A cleanly.
        assert!(state.on_load(c));
        assert_eq!(state.snapshot().0, Some(c));
        assert_eq!(slot_ids(&state), vec![c]);
    }

    #[test]
    fn cleared_and_replaced_frame_ignores_stale_callbacks() {
        let mut state = LiveImageState::default();
        let a = state.push(dummy_src("a"));
        state.clear();
        let d = state.push(dummy_src("d"));

        assert!(!state.on_load(a));
        assert!(!state.on_error(a));
        assert_eq!(state.snapshot().0, None);
        assert_eq!(slot_ids(&state), vec![d]);

        assert!(state.on_error(d));
        assert_eq!(state.snapshot().0, None);
        assert!(slot_ids(&state).is_empty());
    }

    #[test]
    fn shown_resize_reload_emits_only_without_newer_pending_frame() {
        let mut state = LiveImageState::default();
        let a = state.push(dummy_src("a"));
        assert!(state.on_load(a));
        assert!(state.on_load(a));

        let b = state.push(dummy_src("b"));
        assert!(!state.on_load(a));
        assert!(!state.on_error(a));
        assert_eq!(state.snapshot().0, None);
        assert_eq!(slot_ids(&state), vec![b]);
    }
}
