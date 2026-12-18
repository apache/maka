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

use maka_host_runtime::{
    HostError,
    application::host::{AuthenticatedPeerStream, PeerId},
};
use maka_remote_transport::maka_server::{MakaServerClient, WebStreamOffer};
use std::{
    io,
    pin::Pin,
    sync::Mutex,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader, ReadBuf},
    sync::{mpsc, watch},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

pub(super) async fn run(
    client: &MakaServerClient,
    token: &str,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    mut enabled: watch::Receiver<bool>,
    stop: &CancellationToken,
) {
    loop {
        let active = *enabled.borrow_and_update();
        if active {
            tokio::select! {
                () = stop.cancelled() => return,
                changed = enabled.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    continue;
                },
                result = control(client, token, &ingress) => {
                    if let Err(error) = result {
                        log::debug!("Maka Server Web Host stream ended: {error}");
                    }
                }
            }
        }
        tokio::select! {
            () = stop.cancelled() => return,
            changed = enabled.changed() => if changed.is_err() { return; },
            () = tokio::time::sleep(Duration::from_secs(5)), if active => {},
        }
    }
}

async fn control(
    client: &MakaServerClient,
    token: &str,
    ingress: &mpsc::Sender<AuthenticatedPeerStream>,
) -> Result<(), HostError> {
    let stream = client.web_host_control(token).await?;
    let mut offers = BufReader::new(stream);
    let mut attaches = JoinSet::new();
    let mut data = Vec::new();
    loop {
        let mut frame = (&mut offers).take(1024 - data.len() as u64);
        tokio::select! {
            result = attaches.join_next(), if !attaches.is_empty() => {
                if let Some(result) = result {
                    result?;
                }
                continue;
            }
            read = frame.read_until(b'\n', &mut data) => {
                if read? == 0 {
                    return Ok(());
                }
            }
        }
        // A completed read must contain one bounded offer.
        if data.last() != Some(&b'\n') {
            return Err("invalid Maka Server Web stream offer".into());
        }
        let offer: WebStreamOffer = serde_json::from_slice(&data)?;
        data.clear();
        let ingress = ingress.clone();
        let client = client.clone();
        let token = token.to_owned();
        attaches.spawn(async move {
            let result = attach(&client, &token, ingress, offer).await;
            if let Err(error) = result {
                log::debug!("Maka Server Web Host stream attach failed: {error}");
            }
        });
    }
}

async fn attach(
    client: &MakaServerClient,
    token: &str,
    ingress: mpsc::Sender<AuthenticatedPeerStream>,
    offer: WebStreamOffer,
) -> Result<(), HostError> {
    let peer_id = PeerId::new(offer.principal.peer_id().into())?;
    let stream = client.web_host_stream(token, offer.id).await?;
    ingress
        .try_send(AuthenticatedPeerStream {
            peer_id,
            stream: Box::new(HostStream(Mutex::new(stream))),
        })
        .map_err(|error| format!("could not enqueue Web Host stream: {error}").into())
}

// Host channels require Sync. Hyper's upgraded I/O is Send, and the adapter
// exposes it exclusively through &mut self without taking a runtime lock.
struct HostStream(Mutex<reqwest::Upgraded>);

impl HostStream {
    fn io(&mut self) -> Pin<&mut reqwest::Upgraded> {
        Pin::new(self.0.get_mut().expect("Host stream is never locked"))
    }
}

impl AsyncRead for HostStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.io().poll_read(cx, buf)
    }
}

impl AsyncWrite for HostStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.io().poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.io().poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.io().poll_shutdown(cx)
    }
}
