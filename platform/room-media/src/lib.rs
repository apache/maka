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

mod audio;
mod client;
mod devices;
mod hub;
mod local;
mod video;

pub use client::{DesktopMedia, SpaceMediaCommand};
pub use hub::*;
pub use local::{Client, MediaPort};
pub use video::{VideoFrame, VideoFrameStore, VideoSubscription};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MediaTrackId(Uuid);

impl MediaTrackId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for MediaTrackId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for MediaTrackId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Audio,
    Video,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub track_id: MediaTrackId,
    pub owner: String,
    pub kind: MediaKind,
    pub muted: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MediaCodec {
    Pcm16Le = 1,
    Rgba = 2,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MediaFrame {
    Pcm(Bytes),
    Rgba {
        width: u32,
        height: u32,
        rgba: Bytes,
    },
}

impl MediaFrame {
    pub fn kind(&self) -> MediaKind {
        match self {
            Self::Pcm(_) => MediaKind::Audio,
            Self::Rgba { .. } => MediaKind::Video,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaPacketHeader {
    pub track_id: MediaTrackId,
    pub seq: u64,
    pub timestamp_us: u64,
    pub flags: u8,
    pub codec: MediaCodec,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaPacket {
    pub header: MediaPacketHeader,
    pub frame: MediaFrame,
}

const HEADER: usize = 34;
pub const PCM_SAMPLES: usize = 320;
pub const MAX_PACKET: usize = HEADER + 8 + 1920 * 1080 * 4;

impl MediaPacket {
    pub fn new(track_id: MediaTrackId, seq: u64, timestamp_us: u64, frame: MediaFrame) -> Self {
        let codec = match frame {
            MediaFrame::Pcm(_) => MediaCodec::Pcm16Le,
            MediaFrame::Rgba { .. } => MediaCodec::Rgba,
        };
        Self {
            header: MediaPacketHeader {
                track_id,
                seq,
                timestamp_us,
                flags: 0,
                codec,
            },
            frame,
        }
    }

    fn encode(self) -> (Bytes, Bytes) {
        let mut out = BytesMut::with_capacity(1 + HEADER + 8);
        out.put_u8(1);
        let h = self.header;
        out.put_slice(h.track_id.0.as_bytes());
        out.put_u64(h.seq);
        out.put_u64(h.timestamp_us);
        out.put_u8(h.flags);
        out.put_u8(h.codec as u8);
        let payload = match self.frame {
            MediaFrame::Pcm(bytes) => bytes,
            MediaFrame::Rgba {
                width,
                height,
                rgba,
            } => {
                out.put_u32(width);
                out.put_u32(height);
                rgba
            }
        };
        (out.freeze(), payload)
    }

    pub fn decode(mut bytes: Bytes) -> Result<Self, &'static str> {
        if !(HEADER..=MAX_PACKET).contains(&bytes.len()) {
            return Err("bad media packet length");
        }
        let track_id = MediaTrackId(Uuid::from_u128(bytes.get_u128()));
        let seq = bytes.get_u64();
        let timestamp_us = bytes.get_u64();
        let flags = bytes.get_u8();
        let frame = match bytes.get_u8() {
            1 if bytes.len() == PCM_SAMPLES * 2 => MediaFrame::Pcm(bytes),
            2 if bytes.len() > 8 => {
                let width = bytes.get_u32();
                let height = bytes.get_u32();
                if width.checked_mul(height).and_then(|n| n.checked_mul(4))
                    != Some(bytes.len() as u32)
                {
                    return Err("invalid RGBA dimensions");
                }
                MediaFrame::Rgba {
                    width,
                    height,
                    rgba: bytes,
                }
            }
            _ => return Err("invalid media codec or payload length"),
        };
        let mut packet = Self::new(track_id, seq, timestamp_us, frame);
        packet.header.flags = flags;
        Ok(packet)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MediaInput {
    Publish {
        track_id: MediaTrackId,
        kind: MediaKind,
    },
    Unpublish {
        track_id: MediaTrackId,
    },
    Mute {
        track_id: MediaTrackId,
        muted: bool,
    },
    Subscribe {
        track_id: MediaTrackId,
    },
    #[serde(skip)]
    Packet(MediaPacket),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MediaUpdate {
    Tracks(Vec<Track>),
    Packet(MediaPacket),
}

fn control(value: &impl Serialize) -> (Bytes, Bytes) {
    (
        Bytes::from_static(&[0]),
        Bytes::from(serde_json::to_vec(value).expect("serializable media control")),
    )
}

impl MediaInput {
    pub fn encode(self) -> (Bytes, Bytes) {
        match self {
            Self::Packet(packet) => packet.encode(),
            command => control(&command),
        }
    }

    pub fn decode(raw: Bytes) -> Result<Self, String> {
        match raw.first() {
            Some(0) if raw.len() <= 1024 => {
                serde_json::from_slice(&raw[1..]).map_err(|e| e.to_string())
            }
            Some(1) => Ok(Self::Packet(MediaPacket::decode(raw.slice(1..))?)),
            _ => Err("invalid media input".into()),
        }
    }
}

impl MediaUpdate {
    pub fn encode(self) -> (Bytes, Bytes) {
        match self {
            Self::Packet(packet) => packet.encode(),
            Self::Tracks(tracks) => control(&tracks),
        }
    }

    pub fn decode(raw: Bytes) -> Result<Self, String> {
        match raw.first() {
            Some(0) => Ok(Self::Tracks(
                serde_json::from_slice(&raw[1..]).map_err(|e| e.to_string())?,
            )),
            Some(1) => Ok(Self::Packet(MediaPacket::decode(raw.slice(1..))?)),
            _ => Err("invalid media update".into()),
        }
    }
}
