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

use crate::{MediaInput, MediaPacket, MediaTrackId, MediaUpdate, Track};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio::sync::{broadcast, watch};

pub struct MediaFeed {
    tracks: watch::Sender<Vec<Track>>,
    packets: broadcast::Sender<MediaPacket>,
}

impl Default for MediaFeed {
    fn default() -> Self {
        Self {
            tracks: watch::Sender::new(Vec::new()),
            packets: broadcast::Sender::new(16),
        }
    }
}

impl MediaFeed {
    pub fn send(&self, update: MediaUpdate) {
        match update {
            MediaUpdate::Tracks(tracks) => {
                self.tracks.send_replace(tracks);
            }
            MediaUpdate::Packet(packet) => {
                let _ = self.packets.send(packet);
            }
        }
    }

    pub fn subscribe(&self) -> MediaSubscription {
        let mut tracks = self.tracks.subscribe();
        if !tracks.borrow().is_empty() {
            tracks.mark_changed();
        }
        MediaSubscription {
            tracks,
            packets: self.packets.subscribe(),
        }
    }
}

pub struct MediaSubscription {
    tracks: watch::Receiver<Vec<Track>>,
    packets: broadcast::Receiver<MediaPacket>,
}

impl MediaSubscription {
    pub async fn recv(&mut self) -> Option<MediaUpdate> {
        loop {
            tokio::select! {
                biased;
                result = self.tracks.changed() => {
                    result.ok()?;
                    return Some(MediaUpdate::Tracks(self.tracks.borrow_and_update().clone()));
                }
                result = self.packets.recv() => match result {
                    Ok(packet) => {
                        if self.tracks.borrow().iter().any(|t| t.track_id == packet.header.track_id && !t.muted) {
                            return Some(MediaUpdate::Packet(packet));
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    }
}

#[derive(Default)]
struct Router {
    tracks: BTreeMap<MediaTrackId, (Track, Option<u64>)>,
    feed: MediaFeed,
}

impl Router {
    fn announce(&self) {
        self.feed.send(MediaUpdate::Tracks(
            self.tracks
                .values()
                .map(|(track, _)| track.clone())
                .collect(),
        ));
    }
}

#[derive(Clone, Default)]
pub struct MediaHub(Arc<Mutex<Router>>);

impl MediaHub {
    pub fn audience(&self) -> MediaSubscription {
        self.0.lock().unwrap().feed.subscribe()
    }

    pub fn seat(&self, owner: String) -> MediaSeat {
        let mut updates = self.audience();
        updates.tracks.mark_changed();
        MediaSeat {
            hub: self.clone(),
            owner,
            updates,
            published: HashSet::new(),
            subscribed: HashSet::new(),
        }
    }
}

pub struct MediaSeat {
    hub: MediaHub,
    owner: String,
    updates: MediaSubscription,
    published: HashSet<MediaTrackId>,
    subscribed: HashSet<MediaTrackId>,
}

impl MediaSeat {
    pub fn input(&mut self, input: MediaInput) -> Result<(), &'static str> {
        let mut router = self.hub.0.lock().unwrap();
        match input {
            MediaInput::Publish { track_id, kind } => {
                if router.tracks.contains_key(&track_id) {
                    return Err("duplicate media track");
                }
                let track = Track {
                    track_id,
                    kind,
                    owner: self.owner.clone(),
                    muted: false,
                };
                router.tracks.insert(track_id, (track, None));
                self.published.insert(track_id);
            }
            MediaInput::Unpublish { track_id } => {
                if !self.published.remove(&track_id) {
                    return Err("not track publisher");
                }
                router.tracks.remove(&track_id);
            }
            MediaInput::Mute { track_id, muted } => {
                if !self.published.contains(&track_id) {
                    return Err("not track publisher");
                }
                router.tracks.get_mut(&track_id).unwrap().0.muted = muted;
            }
            MediaInput::Subscribe { track_id } => {
                if router.tracks.contains_key(&track_id) {
                    self.subscribed.insert(track_id);
                }
                return Ok(());
            }
            MediaInput::Packet(packet) => {
                let id = packet.header.track_id;
                if !self.published.contains(&id) {
                    return Err("not track publisher");
                }
                let (track, last) = router.tracks.get_mut(&id).unwrap();
                if track.kind != packet.frame.kind() {
                    return Err("wrong track kind");
                }
                if !track.muted && last.is_none_or(|seq| packet.header.seq > seq) {
                    *last = Some(packet.header.seq);
                    router.feed.send(MediaUpdate::Packet(packet));
                }
                return Ok(());
            }
        }
        router.announce();
        Ok(())
    }

    pub async fn recv(&mut self) -> MediaUpdate {
        loop {
            let update = self.updates.recv().await.expect("seat retains hub");
            match &update {
                MediaUpdate::Tracks(tracks) => {
                    self.subscribed
                        .retain(|id| tracks.iter().any(|t| t.track_id == *id));
                }
                MediaUpdate::Packet(packet)
                    if !self.subscribed.contains(&packet.header.track_id) =>
                {
                    continue;
                }
                _ => {}
            }
            return update;
        }
    }
}

impl Drop for MediaSeat {
    fn drop(&mut self) {
        if self.published.is_empty() {
            return;
        }
        let mut router = self.hub.0.lock().unwrap();
        for id in &self.published {
            router.tracks.remove(id);
        }
        router.announce();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaFrame, MediaKind};
    use bytes::Bytes;

    #[tokio::test]
    async fn slow_viewer_skips_backlog_and_sees_mute_and_disconnect() {
        let hub = MediaHub::default();
        let mut a = hub.seat("a".into());
        let mut b = hub.seat("b".into());
        let mut slow = hub.audience();
        let track_id = MediaTrackId::new();
        a.input(MediaInput::Publish {
            track_id,
            kind: MediaKind::Audio,
        })
        .unwrap();
        b.input(MediaInput::Subscribe { track_id }).unwrap();
        let packet = |seq| {
            MediaInput::Packet(MediaPacket::new(
                track_id,
                seq,
                0,
                MediaFrame::Pcm(Bytes::from(vec![0; 640])),
            ))
        };
        assert!(b.input(packet(1)).is_err());
        assert!(matches!(b.recv().await, MediaUpdate::Tracks(t) if t.len()==1 && t[0].owner=="a"));
        for seq in 0..1000 {
            a.input(packet(seq)).unwrap();
            assert!(matches!(b.recv().await, MediaUpdate::Packet(p) if p.header.seq == seq));
        }
        a.input(packet(12)).unwrap();
        assert!(matches!(slow.recv().await,Some(MediaUpdate::Tracks(t)) if t.len()==1));
        assert!(matches!(slow.recv().await,Some(MediaUpdate::Packet(p)) if p.header.seq > 900));
        a.input(MediaInput::Mute {
            track_id,
            muted: true,
        })
        .unwrap();
        a.input(packet(1000)).unwrap();
        assert!(matches!(b.recv().await, MediaUpdate::Tracks(t) if t[0].muted));
        drop(a);
        assert_eq!(slow.recv().await, Some(MediaUpdate::Tracks(vec![])));
        assert_eq!(b.recv().await, MediaUpdate::Tracks(vec![]));
    }
}
