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

use crate::{
    MediaFrame, MediaInput, MediaKind, MediaPacket, MediaTrackId, MediaUpdate, Track,
    VideoFrameStore,
    audio::{Mixer, level},
    devices::{self, Capture},
};
use maka_audio_duplex::{OutputStreamId, Playout};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SpaceMediaCommand {
    PublishTrack {
        kind: MediaKind,
        device_id: Option<String>,
    },
    UnpublishTrack {
        track_id: MediaTrackId,
    },
    SetTrackMuted {
        track_id: MediaTrackId,
        muted: bool,
    },
    SubscribeTrack {
        track_id: MediaTrackId,
    },
    ListTracks,
    ListMicrophones,
}

type Request = (SpaceMediaCommand, oneshot::Sender<Result<Value, String>>);

#[derive(Clone, Default)]
pub struct DesktopMedia {
    sessions: Arc<Mutex<HashMap<String, Weak<Endpoint>>>>,
}

struct Endpoint {
    commands: mpsc::Sender<Request>,
    events: tokio::sync::Mutex<Events>,
}

struct Events {
    tracks: watch::Receiver<Value>,
    levels: broadcast::Receiver<Value>,
}

impl DesktopMedia {
    fn endpoint(&self, token: &str) -> Result<Arc<Endpoint>, String> {
        self.sessions
            .lock()
            .unwrap()
            .get(token)
            .and_then(Weak::upgrade)
            .ok_or_else(|| "Room media is unavailable on this device".into())
    }

    pub async fn command(&self, token: &str, command: Value) -> Result<Value, String> {
        let endpoint = self.endpoint(token)?;
        let command = serde_json::from_value(command).map_err(|e| e.to_string())?;
        let (reply, rx) = oneshot::channel();
        endpoint
            .commands
            .send((command, reply))
            .await
            .map_err(|_| "media session closed")?;
        rx.await.map_err(|_| "media session closed")?
    }

    pub async fn next_event(&self, token: &str) -> Result<Value, String> {
        let Ok(endpoint) = self.endpoint(token) else {
            return Ok(Value::Null);
        };
        let mut events = endpoint.events.lock().await;
        let Events { tracks, levels } = &mut *events;
        loop {
            tokio::select! {
                biased;
                result = tracks.changed() => return Ok(match result {
                    Ok(()) => tracks.borrow_and_update().clone(),
                    Err(_) => Value::Null,
                }),
                level = levels.recv() => match level {
                    Ok(event) => return Ok(event),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(Value::Null),
                }
            }
        }
    }

    pub fn attach(
        &self,
        token: &str,
        path: &str,
        video: VideoFrameStore,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static + use<> {
        let (commands, rx) = mpsc::channel(8);
        let (track_events, tracks) = watch::channel(Value::Null);
        let (level_events, levels) = broadcast::channel(64);
        let endpoint = Arc::new(Endpoint {
            commands,
            events: tokio::sync::Mutex::new(Events { tracks, levels }),
        });
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| s.strong_count() != 0);
        sessions.insert(token.to_owned(), Arc::downgrade(&endpoint));
        let path = path.to_owned();
        async move {
            let _endpoint = endpoint;
            let (can_publish, input, incoming, connection) = crate::local::desktop(path).await?;
            let session = Session {
                can_publish,
                input,
                track_events,
                level_events,
                video,
                tracks: vec![],
                captures: HashMap::new(),
                mixer: Mixer::default(),
                output: None,
                levels: HashMap::new(),
            };
            tokio::select! {
                result = connection => result,
                () = session.run(rx,incoming) => Ok(()),
            }
        }
    }
}

pub(super) fn room_output() -> Result<Playout, String> {
    Playout::start(
        OutputStreamId(0),
        maka_audio_duplex::SAMPLE_RATE as u32,
        0,
        5 * crate::PCM_SAMPLES,
    )
}

struct Publication {
    capture: Capture,
    active_since: Option<devices::Position>,
    seq: u64,
}

struct Session {
    can_publish: bool,
    input: mpsc::Sender<MediaInput>,
    track_events: watch::Sender<Value>,
    level_events: broadcast::Sender<Value>,
    video: VideoFrameStore,
    tracks: Vec<Track>,
    captures: HashMap<MediaTrackId, Publication>,
    mixer: Mixer,
    output: Option<(Playout, tokio::time::Interval)>,
    levels: HashMap<MediaTrackId, Instant>,
}

#[derive(Clone)]
struct CaptureTx {
    frames: broadcast::Sender<(MediaTrackId, devices::Position, Instant, MediaFrame)>,
    failed: mpsc::UnboundedSender<MediaTrackId>,
}

impl Session {
    async fn control(
        &mut self,
        command: SpaceMediaCommand,
        frames: &CaptureTx,
        incoming: &mut mpsc::Receiver<MediaUpdate>,
    ) -> Result<Value, String> {
        use SpaceMediaCommand::*;
        match command {
            ListTracks => return Ok(json!(self.tracks)),
            ListMicrophones => {
                let mics = tokio::task::spawn_blocking(devices::microphones)
                    .await
                    .map_err(|e| e.to_string())??;
                return Ok(json!(mics));
            }
            PublishTrack { kind, device_id } => {
                if !self.can_publish {
                    return Err("audience cannot publish".into());
                }
                let track_id = MediaTrackId::new();
                let tx = frames.clone();
                let capture = tokio::task::spawn_blocking(move || {
                    Capture::start(
                        kind,
                        device_id.as_deref(),
                        move |position, frame| {
                            let _ = tx.frames.send((track_id, position, Instant::now(), frame));
                        },
                        move || {
                            let _ = tx.failed.send(track_id);
                        },
                    )
                })
                .await
                .map_err(|e| e.to_string())??;
                self.captures.insert(
                    track_id,
                    Publication {
                        active_since: Some(capture.position()),
                        capture,
                        seq: 0,
                    },
                );
                if self
                    .input
                    .send(MediaInput::Publish { track_id, kind })
                    .await
                    .is_err()
                {
                    self.stop_capture(track_id).ok_or("not track publisher")?;
                    return Err("media link closed".into());
                }
                self.wait_for(incoming, track_id, Some(false)).await?;
                return Ok(json!(
                    self.tracks.iter().find(|t| t.track_id == track_id).unwrap()
                ));
            }
            UnpublishTrack { track_id } => {
                self.stop_capture(track_id).ok_or("not track publisher")?;
                self.input
                    .send(MediaInput::Unpublish { track_id })
                    .await
                    .map_err(|_| "media link closed")?;
                self.wait_for(incoming, track_id, None).await?;
            }
            SetTrackMuted { track_id, muted } => {
                let publication = self
                    .captures
                    .get_mut(&track_id)
                    .ok_or("not track publisher")?;
                publication.active_since = (!muted).then(|| publication.capture.position());
                self.input
                    .send(MediaInput::Mute { track_id, muted })
                    .await
                    .map_err(|_| "media link closed")?;
                self.wait_for(incoming, track_id, Some(muted)).await?;
            }
            SubscribeTrack { track_id } => {
                let track = self
                    .tracks
                    .iter()
                    .find(|t| t.track_id == track_id)
                    .ok_or("unknown media track")?;
                if track.kind == MediaKind::Audio {
                    if self.captures.contains_key(&track_id) {
                        return Err("cannot play microphone into itself".into());
                    }
                    if self.output.is_none() {
                        let output = tokio::task::spawn_blocking(room_output)
                            .await
                            .map_err(|e| e.to_string())??;
                        let mut tick = tokio::time::interval(Duration::from_millis(20));
                        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        self.output = Some((output, tick));
                    }
                }
                self.input
                    .send(MediaInput::Subscribe { track_id })
                    .await
                    .map_err(|_| "media link closed")?;
            }
        }
        Ok(Value::Null)
    }

    fn stop_capture(&mut self, track_id: MediaTrackId) -> Option<()> {
        let publication = self.captures.remove(&track_id)?;
        tokio::task::spawn_blocking(move || publication.capture.stop());
        Some(())
    }

    async fn next_update(
        &mut self,
        incoming: &mut mpsc::Receiver<MediaUpdate>,
    ) -> Option<MediaUpdate> {
        let Some((output, tick)) = &mut self.output else {
            return incoming.recv().await;
        };
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    if let Some(samples) = self.mixer.mix()
                        && output.queued_samples() <= 4 * crate::PCM_SAMPLES
                        && let Err(error) = output.push(&samples)
                    {
                        log::error!("Room playback failed: {error}");
                        return None;
                    }
                }
                update = incoming.recv() => return update,
            }
        }
    }

    async fn wait_for(
        &mut self,
        incoming: &mut mpsc::Receiver<MediaUpdate>,
        id: MediaTrackId,
        muted: Option<bool>,
    ) -> Result<(), String> {
        while self
            .tracks
            .iter()
            .find(|t| t.track_id == id)
            .map(|t| t.muted)
            != muted
        {
            let update = self
                .next_update(incoming)
                .await
                .ok_or("media link closed")?;
            self.receive(update);
        }
        Ok(())
    }

    fn meter(&mut self, id: MediaTrackId, frame: &MediaFrame) {
        if let MediaFrame::Pcm(pcm) = frame {
            let now = Instant::now();
            if self
                .levels
                .get(&id)
                .is_none_or(|last| now.duration_since(*last) >= Duration::from_millis(100))
            {
                self.levels.insert(id, now);
                let _ = self
                    .level_events
                    .send(json!({"type":"audioLevel","trackId":id,"level":level(pcm)}));
            }
        }
    }

    fn receive(&mut self, update: MediaUpdate) {
        match update {
            MediaUpdate::Tracks(tracks) => {
                for track in &self.tracks {
                    let id = track.track_id;
                    if !tracks.iter().any(|t| t.track_id == id && !t.muted) {
                        self.mixer.clear(id);
                        self.levels.remove(&id);
                        if track.kind == MediaKind::Video {
                            self.video.update(id, None);
                        }
                    }
                }
                self.track_events
                    .send_replace(json!({"type":"tracksChanged","tracks":tracks}));
                self.tracks = tracks;
            }
            MediaUpdate::Packet(packet) => {
                let track_id = packet.header.track_id;
                self.meter(track_id, &packet.frame);
                match packet.frame {
                    MediaFrame::Pcm(pcm) => self.mixer.push(track_id, pcm),
                    frame @ MediaFrame::Rgba { .. } => {
                        self.video.update(track_id, Some(frame));
                    }
                }
            }
        }
    }

    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Request>,
        mut updates: mpsc::Receiver<MediaUpdate>,
    ) {
        if self.can_publish {
            let Some(initial) = updates.recv().await else {
                return;
            };
            self.receive(initial);
        }
        let (frames, mut captured) = broadcast::channel(8);
        let (failed, mut failures) = mpsc::unbounded_channel();
        let frames = CaptureTx { frames, failed };
        let start = Instant::now();
        loop {
            tokio::select! {
                command = commands.recv() => {
                    let Some((command,reply)) = command else { break };
                    let _ = reply.send(self.control(command,&frames,&mut updates).await);
                }
                update = self.next_update(&mut updates) => {
                    let Some(update) = update else { break };
                    self.receive(update);
                }
                Some(track_id) = failures.recv() => {
                    if self.stop_capture(track_id).is_some()
                        && self.input.send(MediaInput::Unpublish { track_id }).await.is_err()
                    {
                        break;
                    }
                }
                sample = captured.recv() => {
                    let Ok((id,position,at,frame)) = sample else { continue };
                    let Some(publication) = self.captures.get_mut(&id) else { continue };
                    if publication.active_since.is_none_or(|since| !since.accepts(position)) { continue; }
                    publication.seq+=1;
                    let packet = MediaPacket::new(id,publication.seq,at.duration_since(start).as_micros() as u64,frame);
                    self.meter(id,&packet.frame);
                    match self.input.try_send(MediaInput::Packet(packet)) {
                        Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                        Err(mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.video.clear();
        let devices = (std::mem::take(&mut self.captures), self.output.take());
        tokio::task::spawn_blocking(move || drop(devices));
    }
}
