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
use maka_room_media::{MAX_PACKET, MediaInput, MediaPort, MediaSeat, MediaUpdate};

async fn write_media(send: &mut RoomSendStream, (header, payload): (Bytes, Bytes)) -> Result<()> {
    send.write_all(&((header.len() + payload.len()) as u32).to_be_bytes())
        .await?;
    send.write_chunk(header).await?;
    send.write_chunk(payload).await?;
    Ok(())
}

pub async fn write_media_input(send: &mut RoomSendStream, input: MediaInput) -> Result<()> {
    write_media(send, input.encode()).await
}

pub async fn write_media_update(send: &mut RoomSendStream, update: MediaUpdate) -> Result<()> {
    write_media(send, update.encode()).await
}

fn reader(recv: RoomRecvStream) -> ReliableRecv {
    ReliableRecv {
        id: LaneId(recv.id().index()),
        recv,
        direction: Direction::Duplex,
        home: false,
        frame: FrameReader::default(),
    }
}

async fn read_update(recv: &mut ReliableRecv) -> Result<MediaUpdate> {
    let raw = Bytes::from(
        recv.read_frame(MAX_PACKET + 1)
            .await?
            .ok_or("media stream closed")?,
    );
    Ok(MediaUpdate::decode(raw)?)
}

pub(super) async fn receive_audience(
    connection: &RoomConnection,
    media: &mut Option<ReliableRecv>,
) -> Result<MediaUpdate> {
    if media.is_none() {
        *media = Some(reader(connection.accept_uni().await?));
    }
    read_update(media.as_mut().unwrap()).await
}

pub struct MediaLane {
    send: RoomSendStream,
    recv: ReliableRecv,
}

impl RoomMux {
    pub async fn media(&self, open: OpenLane) -> Result<MediaLane> {
        if open.spec != LaneSpec::Media {
            return Err("expected media lane".into());
        }
        let (mut offer, RoutePlan::Home) = self.request(&open, None).await? else {
            return Err("media requires Home authority".into());
        };
        let prefix = header(offer.id)?;
        offer.send.write_all(&prefix).await?;
        let mut send = self.connection.open_uni().await?;
        send.write_all(&prefix).await?;
        offer.send.finish()?;
        Ok(MediaLane {
            send,
            recv: reader(offer.recv),
        })
    }
}

impl MediaLane {
    pub async fn send(&mut self, input: MediaInput) -> Result<()> {
        write_media_input(&mut self.send, input).await
    }

    pub async fn recv(&mut self) -> Result<MediaUpdate> {
        read_update(&mut self.recv).await
    }

    pub async fn drive(mut self, mut port: MediaPort) -> Result<()> {
        tokio::select! {
            result = async {
                while let Some(input) = port.input.recv().await {
                    write_media_input(&mut self.send,input).await?;
                }
                Ok(())
            } => result,
            result = async {
                loop {
                    let update = read_update(&mut self.recv).await?;
                    if port.updates.send(update).await.is_err() { return Ok(()); }
                }
            } => result,
        }
    }
}

impl Offer {
    pub async fn serve_media(mut self, mut seat: MediaSeat) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        let registration = self.mux.register(self.id, Route::Incoming(tx)).await?;
        self.grant().await?;
        let mut recv = reader(tokio::select! {
            stream = rx => stream?,
            closed = self.send.stopped() => return Err(format!("media lane closed: {closed:?}").into()),
        });
        drop(registration);
        loop {
            tokio::select! {
                raw = recv.read_frame(MAX_PACKET+1) => {
                    let Some(raw) = raw? else {return Ok(())};
                    seat.input(MediaInput::decode(raw.into())?)?;
                }
                update = seat.recv() => write_media_update(&mut self.send,update).await?,
            }
        }
    }
}
