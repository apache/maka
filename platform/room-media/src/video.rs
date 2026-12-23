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

use crate::{MediaFrame, MediaTrackId};
use bytes::Bytes;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Bytes,
    pub generation: u64,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Slot {
    frame: Option<VideoFrame>,
    generation: u64,
    listeners: Arc<Vec<Wake>>,
}

type Tracks = Mutex<HashMap<String, Slot>>;

#[derive(Clone, Default)]
pub struct VideoFrameStore {
    scopes: Arc<Mutex<HashMap<String, Weak<Tracks>>>>,
    tracks: Arc<Tracks>,
}

pub struct VideoSubscription {
    tracks: Arc<Tracks>,
    track_id: String,
    wake: Wake,
}

impl VideoFrameStore {
    pub fn scoped(&self, scope: &str) -> Self {
        let mut scopes = self.scopes.lock().unwrap();
        let tracks = scopes
            .get(scope)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                scopes.retain(|_, tracks| tracks.strong_count() != 0);
                let tracks = Arc::new(Tracks::default());
                scopes.insert(scope.to_owned(), Arc::downgrade(&tracks));
                tracks
            });
        Self {
            scopes: self.scopes.clone(),
            tracks,
        }
    }

    pub fn listen(
        &self,
        track_id: &str,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> VideoSubscription {
        let wake: Wake = Arc::new(wake);
        let mut slots = self.tracks.lock().unwrap();
        let slot = slots.entry(track_id.to_owned()).or_default();
        Arc::make_mut(&mut slot.listeners).push(wake.clone());
        VideoSubscription {
            tracks: self.tracks.clone(),
            track_id: track_id.to_owned(),
            wake,
        }
    }
}

impl VideoSubscription {
    pub fn latest(&self) -> Option<VideoFrame> {
        self.tracks.lock().unwrap()[&self.track_id].frame.clone()
    }
}

impl Drop for VideoSubscription {
    fn drop(&mut self) {
        let mut slots = self.tracks.lock().unwrap();
        let slot = slots.get_mut(&self.track_id).unwrap();
        Arc::make_mut(&mut slot.listeners).retain(|wake| !Arc::ptr_eq(wake, &self.wake));
        if slot.listeners.is_empty() {
            slots.remove(&self.track_id);
        }
    }
}

impl VideoFrameStore {
    pub(crate) fn update(&self, id: MediaTrackId, frame: Option<MediaFrame>) {
        let mut buffer = Uuid::encode_buffer();
        let track_id: &str = id.0.as_hyphenated().encode_lower(&mut buffer);
        let listeners = {
            let mut slots = self.tracks.lock().unwrap();
            let Some(slot) = slots.get_mut(track_id) else {
                return;
            };
            slot.frame = frame.map(|frame| {
                let MediaFrame::Rgba {
                    width,
                    height,
                    rgba,
                } = frame
                else {
                    unreachable!("audio on the video channel")
                };
                slot.generation += 1;
                VideoFrame {
                    width,
                    height,
                    rgba,
                    generation: slot.generation,
                }
            });
            slot.listeners.clone()
        };
        for wake in listeners.iter() {
            wake();
        }
    }

    pub(crate) fn clear(&self) {
        let listeners: Vec<_> = self
            .tracks
            .lock()
            .unwrap()
            .values_mut()
            .filter_map(|slot| slot.frame.take().map(|_| slot.listeners.clone()))
            .collect();
        for group in listeners {
            for wake in group.iter() {
                wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: Bytes) -> MediaFrame {
        MediaFrame::Rgba {
            width: 1,
            height: 1,
            rgba,
        }
    }

    #[test]
    fn latest_overwrites_without_copy_and_wakes_only_live_listeners_in_scope() {
        let store = VideoFrameStore::default();
        let producer = store.scoped("a");
        let id = MediaTrackId::new();
        let track = id.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let first = store.scoped("a").listen(&track, {
            let tx = tx.clone();
            move || tx.send(1).unwrap()
        });
        let second = store
            .scoped("a")
            .listen(&track, move || tx.send(2).unwrap());
        let other = store.scoped("b").listen(&track, || panic!("wrong scope"));
        let red = Bytes::from(vec![255, 0, 0, 255]);
        producer.update(id, Some(pixel(red.clone())));
        let old = first.latest().unwrap();
        assert_eq!(old.rgba.as_ptr(), red.as_ptr());
        assert_eq!(old.generation, 1);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [1, 2]);
        drop(first);
        let blue = Bytes::from(vec![0, 0, 255, 255]);
        producer.update(id, Some(pixel(blue.clone())));
        let latest = second.latest().unwrap();
        assert_eq!(latest.rgba.as_ptr(), blue.as_ptr());
        assert_eq!(latest.generation, 2);
        assert_eq!(&old.rgba[..], &[255, 0, 0, 255]);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [2]);
        assert!(other.latest().is_none());
        producer.update(id, None);
        assert!(second.latest().is_none());
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [2]);
        producer.update(id, Some(pixel(blue)));
        assert_eq!(second.latest().unwrap().generation, 3);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [2]);
        producer.clear();
        assert!(second.latest().is_none());
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [2]);
        drop(second);
        producer.update(id, Some(pixel(red)));
        assert!(producer.listen(&track, || {}).latest().is_none());
    }
}
