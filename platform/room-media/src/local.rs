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

use crate::{MediaHub, MediaInput, MediaUpdate};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

#[derive(Clone)]
pub struct Client {
    path: Option<String>,
    _lease: Arc<oneshot::Sender<()>>,
}

pub struct MediaPort {
    pub input: mpsc::Receiver<MediaInput>,
    pub updates: mpsc::Sender<MediaUpdate>,
}

impl MediaHub {
    pub fn client(&self, owner: String) -> Result<Client, String> {
        let mut seat = self.seat(owner);
        let (client, mut port) = Client::seat()?;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    input = port.input.recv() => {
                        let Some(input) = input else { break };
                        if let Err(error) = seat.input(input) {
                            log::warn!("local media session closed: {error}");
                            break;
                        }
                    }
                    update = seat.recv() => if port.updates.send(update).await.is_err() { break },
                }
            }
        });
        Ok(client)
    }
}

impl Client {
    pub fn seat() -> Result<(Self, MediaPort), String> {
        Self::open(true)
    }

    pub fn audience() -> Result<(Self, MediaPort), String> {
        Self::open(false)
    }

    fn open(can_publish: bool) -> Result<(Self, MediaPort), String> {
        let (input, inputs) = mpsc::channel(8);
        let (updates, incoming) = mpsc::channel(8);
        let (lease, stop) = oneshot::channel();
        #[cfg(target_os = "macos")]
        let path = Some(ipc::serve(can_publish, stop, input, incoming).map_err(|e| e.to_string())?);
        #[cfg(not(target_os = "macos"))]
        let path = {
            drop((can_publish, stop, input, incoming));
            None
        };
        Ok((
            Self {
                path,
                _lease: Arc::new(lease),
            },
            MediaPort {
                input: inputs,
                updates,
            },
        ))
    }

    pub fn media_socket(&self) -> Option<String> {
        self.path.clone()
    }
}

#[cfg(target_os = "macos")]
pub(crate) use ipc::desktop;

#[cfg(target_os = "macos")]
mod ipc {
    use super::*;
    use bytes::Bytes;
    use std::{fs::Permissions, io, os::unix::fs::PermissionsExt};
    use tokio::{
        io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
        net::{UnixListener, UnixStream},
    };

    const PREFIX: &str = "maka-media-";

    async fn write(
        writer: &mut (impl AsyncWrite + Unpin),
        (head, payload): (Bytes, Bytes),
    ) -> io::Result<()> {
        writer
            .write_u32((head.len() + payload.len()) as u32)
            .await?;
        writer.write_all(&head).await?;
        writer.write_all(&payload).await
    }

    async fn read(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Bytes> {
        let size = reader.read_u32().await? as usize;
        if size > crate::MAX_PACKET + 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes).await?;
        Ok(bytes.into())
    }

    pub(super) fn serve(
        can_publish: bool,
        stop: oneshot::Receiver<()>,
        input: mpsc::Sender<MediaInput>,
        mut updates: mpsc::Receiver<MediaUpdate>,
    ) -> io::Result<String> {
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .rand_bytes(20)
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let path = dir.path().join("link");
        let listener = UnixListener::bind(&path)?;
        tokio::spawn(async move {
            let run = async move {
                let (mut stream, _) = listener.accept().await?;
                drop(listener);
                drop(dir);
                stream.write_u8(u8::from(can_publish)).await?;
                let (mut reader, mut writer) = stream.split();
                tokio::select! {
                    result = async {
                        loop {
                            let raw = read(&mut reader).await?;
                            let message = MediaInput::decode(raw).map_err(io::Error::other)?;
                            if input.send(message).await.is_err() {return io::Result::Ok(())}
                        }
                    } => result,
                    result = async {
                        while let Some(update) = updates.recv().await { write(&mut writer,update.encode()).await?; }
                        Ok(())
                    } => result,
                }
            };
            tokio::select! {
                _ = stop => {}
                result = run => if let Err(error) = result && error.kind()!=io::ErrorKind::UnexpectedEof {
                    log::warn!("Room media socket closed: {error}");
                }
            }
        });
        Ok(path.to_str().ok_or(io::ErrorKind::InvalidInput)?.to_owned())
    }

    pub(crate) async fn desktop(
        path: String,
    ) -> Result<
        (
            bool,
            mpsc::Sender<MediaInput>,
            mpsc::Receiver<MediaUpdate>,
            impl Future<Output = Result<(), String>>,
        ),
        String,
    > {
        let path = std::path::Path::new(&path);
        let dir = path.parent().ok_or("missing media directory")?;
        if !path.is_absolute()
            || path.file_name() != Some("link".as_ref())
            || !dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with(PREFIX))
        {
            return Err("invalid media socket".into());
        }
        let mut stream = UnixStream::connect(path).await.map_err(|e| e.to_string())?;
        let can_publish = stream.read_u8().await.map_err(|e| e.to_string())? == 1;
        let (tx, mut inputs) = mpsc::channel::<MediaInput>(8);
        let (updates, rx) = mpsc::channel(8);
        let connect = async move {
            let (mut reader, mut writer) = stream.split();
            tokio::select! {
                result = async {
                    loop {
                        let raw = read(&mut reader).await.map_err(|e|e.to_string())?;
                        if updates.send(MediaUpdate::decode(raw)?).await.is_err() { return Ok(()) }
                    }
                } => result,
                result = async {
                    while let Some(input) = inputs.recv().await { write(&mut writer,input.encode()).await.map_err(|e|e.to_string())?; }
                    Ok(())
                } => result,
            }
        };
        Ok((can_publish, tx, rx, connect))
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn desktop(
    _path: String,
) -> Result<
    (
        bool,
        mpsc::Sender<MediaInput>,
        mpsc::Receiver<MediaUpdate>,
        std::future::Pending<Result<(), String>>,
    ),
    String,
> {
    Err("Room devices require macOS".into())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::{
        DesktopMedia, MediaFrame, MediaKind, MediaPacket, MediaTrackId, Track, VideoFrameStore,
    };
    use bytes::Bytes;
    use serde_json::json;

    #[tokio::test]
    async fn native_audience_receives_pixels_but_only_reports_metadata() {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let (client, mut port) = Client::audience().unwrap();
            let desktop = DesktopMedia::default();
            let video = VideoFrameStore::default();
            let track_id = MediaTrackId::new();
            let wake = Arc::new(tokio::sync::Notify::new());
            let slot = video.listen(&track_id.to_string(), {
                let wake = wake.clone();
                move || wake.notify_one()
            });
            let socket = std::path::PathBuf::from(client.media_socket().unwrap());
            let dir = socket.parent().unwrap();
            let alternate = tempfile::tempdir_in("/tmp").unwrap();
            let alias = alternate.path().join(dir.file_name().unwrap());
            std::os::unix::fs::symlink(dir, &alias).unwrap();
            let run = desktop.attach("watch", alias.join("link").to_str().unwrap(), video);
            let task = tokio::spawn(run);
            let tracks = vec![Track {track_id, kind:MediaKind::Video, owner:"alice".into(),muted:false}];
            port.updates.send(MediaUpdate::Tracks(tracks)).await.unwrap();
            assert_eq!(desktop.next_event("watch").await.unwrap(),json!({
                "type":"tracksChanged","tracks":[{"trackId":track_id,"owner":"alice","kind":"video","muted":false}]
            }));
            assert_eq!(desktop.command("watch",json!({"op":"publishTrack","kind":"video"})).await.unwrap_err(),"audience cannot publish");
            desktop.command("watch", json!({"op":"subscribeTrack","trackId":track_id})).await.unwrap();
            assert_eq!(port.input.recv().await,Some(MediaInput::Subscribe{track_id}));
            let frame = MediaFrame::Rgba{width:1,height:1,rgba:Bytes::from_static(&[13,42,57,255])};
            port.updates.send(MediaUpdate::Packet(MediaPacket::new(track_id,1,50,frame))).await.unwrap();
            wake.notified().await;
            assert_eq!(&slot.latest().unwrap().rgba[..], &[13,42,57,255]);
            port.updates.send(MediaUpdate::Tracks(vec![])).await.unwrap();
            assert_eq!(desktop.next_event("watch").await.unwrap(), json!({"type":"tracksChanged","tracks":[]}));
            assert!(slot.latest().is_none());
            drop(client);
            let _closed = task.await.unwrap();
            assert_eq!(desktop.next_event("watch").await.unwrap(),serde_json::Value::Null);
        }).await.expect("native media bridge stalled");
    }

    #[tokio::test]
    async fn slow_ui_sees_the_track_snapshot_before_buffered_levels() {
        let (client, port) = Client::audience().unwrap();
        let desktop = DesktopMedia::default();
        let video = VideoFrameStore::default();
        let camera = MediaTrackId::new();
        let ready = Arc::new(tokio::sync::Notify::new());
        let _slot = video.listen(&camera.to_string(), {
            let ready = ready.clone();
            move || ready.notify_one()
        });
        let run = desktop.attach("watch", &client.media_socket().unwrap(), video);
        let task = tokio::spawn(run);
        let track = |track_id, kind| Track {
            track_id,
            kind,
            owner: "speaker".into(),
            muted: false,
        };
        let mut tracks = vec![track(camera, MediaKind::Video)];
        let mut frames = Vec::new();
        for _ in 0..100 {
            let id = MediaTrackId::new();
            tracks.push(track(id, MediaKind::Audio));
            frames.push(MediaPacket::new(
                id,
                1,
                0,
                MediaFrame::Pcm(Bytes::from([0, 64].repeat(320))),
            ));
        }
        port.updates
            .send(MediaUpdate::Tracks(tracks))
            .await
            .unwrap();
        let pixel = MediaFrame::Rgba {
            width: 1,
            height: 1,
            rgba: Bytes::from_static(&[0, 0, 0, 255]),
        };
        frames.push(MediaPacket::new(camera, 1, 0, pixel));
        for packet in frames {
            port.updates
                .send(MediaUpdate::Packet(packet))
                .await
                .unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(3), ready.notified())
            .await
            .unwrap();
        let snapshot = desktop.next_event("watch").await.unwrap();
        assert_eq!(snapshot["type"], "tracksChanged");
        assert_eq!(snapshot["tracks"].as_array().unwrap().len(), 101);
        let level = desktop.next_event("watch").await.unwrap();
        assert_eq!(level["type"], "audioLevel");
        assert_eq!(level["level"], 0.5);
        task.abort();
    }
}
