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

//! Co-located bidirectional peer links (e.g. Windows Host <-> WSL Host) over local IPC.

use super::{
    Host,
    access::Authority,
    client::{Channel, Client, OpenChannel},
    protocol::{Opening, Request, Response, VERSION},
};
use crate::application::{
    PeerRootSummary, RootCallError, RootIngressGrant, RootRouter, RootStream,
    transport::wire::{self, Reply},
};
use maka_capabilities::call::Attachments;
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    future::{Future, poll_fn},
    io,
    pin::Pin,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    task::Poll,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{broadcast, mpsc, oneshot},
    task::JoinSet,
};
use tokio_util::{
    compat::{Compat, FuturesAsyncReadCompatExt, TokioAsyncReadCompatExt},
    sync::CancellationToken,
};
use uuid::Uuid;
use yamux::{Config, Mode};

type YamuxStream = Compat<yamux::Stream>;
type OpenRequest = oneshot::Sender<YamuxStream>;

#[derive(Clone)]
struct LocalPeerEntry {
    generation: u64,
    name: String,
    open: mpsc::Sender<OpenRequest>,
    cancel: CancellationToken,
}

pub(crate) struct LocalPeerRouter {
    links: RwLock<BTreeMap<String, LocalPeerEntry>>,
    next_generation: AtomicU64,
    online_tx: broadcast::Sender<String>,
}

impl Default for LocalPeerRouter {
    fn default() -> Self {
        let (online_tx, _) = broadcast::channel(64);
        Self {
            links: RwLock::new(BTreeMap::new()),
            next_generation: AtomicU64::new(1),
            online_tx,
        }
    }
}

impl LocalPeerRouter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn peers(&self) -> Vec<PeerRootSummary> {
        self.links
            .read()
            .unwrap()
            .iter()
            .map(|(root_id, entry)| PeerRootSummary {
                root_id: root_id.clone(),
                name: entry.name.clone(),
                online: true,
                underlying_root_id: None,
            })
            .collect()
    }

    pub(crate) fn subscribe_online(&self) -> broadcast::Receiver<String> {
        self.online_tx.subscribe()
    }

    pub(crate) fn close_all(&self) {
        let links = std::mem::take(&mut *self.links.write().unwrap());
        for (_, entry) in links {
            entry.cancel.cancel();
        }
    }

    pub(crate) fn has_route(&self, root_id: &str) -> bool {
        self.links.read().unwrap().contains_key(root_id)
    }

    fn opener_for(&self, root_id: &str) -> Option<(u64, mpsc::Sender<OpenRequest>)> {
        self.links
            .read()
            .unwrap()
            .get(root_id)
            .map(|entry| (entry.generation, entry.open.clone()))
    }

    fn insert_link(
        &self,
        root_id: String,
        name: String,
        open: mpsc::Sender<OpenRequest>,
        cancel: CancellationToken,
    ) -> (u64, Option<LocalPeerEntry>) {
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let previous = self.links.write().unwrap().insert(
            root_id.clone(),
            LocalPeerEntry {
                generation,
                name,
                open,
                cancel,
            },
        );
        let _ = self.online_tx.send(root_id);
        (generation, previous)
    }

    pub(super) fn is_current(&self, root_id: &str, generation: u64) -> bool {
        self.links
            .read()
            .unwrap()
            .get(root_id)
            .is_some_and(|entry| entry.generation == generation)
    }

    fn remove_if_current(&self, root_id: &str, generation: u64) {
        let mut links = self.links.write().unwrap();
        if links
            .get(root_id)
            .is_some_and(|entry| entry.generation == generation)
        {
            links.remove(root_id);
        }
    }

    pub(crate) fn run_link<S>(
        self: Arc<Self>,
        host: Arc<Host>,
        root_id: String,
        name: String,
        initiator: bool,
        stream: S,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Box::pin(async move {
            let (open_tx, mut open_rx) = mpsc::channel::<OpenRequest>(32);
            let link_cancel = CancellationToken::new();
            let (generation, previous) =
                self.insert_link(root_id.clone(), name, open_tx, link_cancel.clone());
            if let Some(previous) = previous {
                previous.cancel.cancel();
                host.revoke_co_located_root(&root_id, previous.generation)
                    .await;
            }

            let mode = if initiator {
                Mode::Client
            } else {
                Mode::Server
            };
            let mut mux = yamux::Connection::new(stream.compat(), Config::default(), mode);
            let mut inbound_tasks = JoinSet::new();
            let mut opening = None::<OpenRequest>;

            let drive = async {
                loop {
                    enum Event {
                        Inbound(Option<std::result::Result<yamux::Stream, yamux::ConnectionError>>),
                        Outbound(std::result::Result<yamux::Stream, yamux::ConnectionError>),
                        TaskDone,
                        Cancelled,
                    }

                    let event = tokio::select! {
                        biased;
                        () = host.stop.cancelled() => Event::Cancelled,
                        () = link_cancel.cancelled() => Event::Cancelled,
                        Some(_) = inbound_tasks.join_next(), if !inbound_tasks.is_empty() => Event::TaskDone,
                        ev = poll_fn(|cx| {
                            if opening.as_ref().is_some_and(oneshot::Sender::is_closed) {
                                opening = None;
                            }
                            if opening.is_none()
                                && let Poll::Ready(Some(req)) = open_rx.poll_recv(cx)
                            {
                                opening = Some(req);
                            }
                            if opening.is_some() {
                                match mux.poll_new_outbound(cx) {
                                    Poll::Ready(result) => return Poll::Ready(Event::Outbound(result)),
                                    Poll::Pending => {}
                                }
                            }
                            match mux.poll_next_inbound(cx) {
                                Poll::Ready(inbound) => Poll::Ready(Event::Inbound(inbound)),
                                Poll::Pending => Poll::Pending,
                            }
                        }) => ev,
                    };

                    match event {
                        Event::TaskDone => {}
                        Event::Outbound(Ok(stream)) => {
                            if let Some(reply) = opening.take() {
                                let _ = reply.send(stream.compat());
                            }
                        }
                        Event::Outbound(Err(_))
                        | Event::Inbound(None)
                        | Event::Inbound(Some(Err(_))) => {
                            break;
                        }
                        Event::Inbound(Some(Ok(stream))) => {
                            let host = host.clone();
                            let root_id = root_id.clone();
                            inbound_tasks.spawn(async move {
                                // Never cancel host.channel mid-flight on link teardown: revocation
                                // and mux EOF drive the anchor to exit so transport.close() and
                                // Host.sessions removal always execute.
                                let _ = Box::pin(host.channel(
                                    stream.compat(),
                                    Authority::CoLocatedRoot {
                                        root_id,
                                        generation,
                                    },
                                ))
                                .await;
                            });
                        }
                        Event::Cancelled => break,
                    }
                }
            };

            drive.await;
            // yamux 0.14 Connection::drop only closes and wakes active streams when dropped in
            // State::Active; advancing into State::Closing via poll_close would skip drop_all_streams.
            drop(mux);
            link_cancel.cancel();
            self.remove_if_current(&root_id, generation);
            host.revoke_co_located_root(&root_id, generation).await;
            drop(open_rx);
            drop(opening);
            while inbound_tasks.join_next().await.is_some() {}
        })
    }

    pub(crate) async fn call(
        &self,
        root: &str,
        endpoint: &str,
        method: &str,
        input: Value,
        attachments: Attachments,
        mutation: Option<Uuid>,
    ) -> Result<Value, RootCallError> {
        let (generation, sender) = self.opener_for(root).ok_or_else(|| {
            RootCallError::Unavailable(format!("Co-located Root {root} is disconnected"))
        })?;
        let open: OpenChannel = Arc::new(move || {
            let sender = sender.clone();
            Box::pin(async move {
                let (reply_tx, reply_rx) = oneshot::channel();
                sender.send(reply_tx).await.map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "co-located peer link closed")
                })?;
                let stream = reply_rx.await.map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "co-located peer link closed")
                })?;
                Ok(Box::new(stream) as Channel)
            })
        });

        let mut client = Client::connect_authenticated_peer(open, None)
            .await
            .map_err(RootCallError::Unavailable)?;

        let still_authorized = self
            .links
            .read()
            .unwrap()
            .get(root)
            .is_some_and(|entry| entry.generation == generation);
        let result = if !still_authorized {
            Err(RootCallError::Unavailable(format!(
                "Co-located Root {root} disconnected"
            )))
        } else if client.source().state_domain == root {
            call_root_client(&client, endpoint, method, input, attachments, mutation).await
        } else {
            Err(RootCallError::Rejected(format!(
                "co-located peer did not publish Root {root}"
            )))
        };
        let cleanup = client.close().await.map_err(RootCallError::Unavailable);
        let value = result?;
        cleanup?;
        Ok(value)
    }

    pub(crate) async fn open_stream(
        &self,
        root: &str,
        channel: &str,
    ) -> Result<RootStream, RootCallError> {
        let (generation, sender) = self.opener_for(root).ok_or_else(|| {
            RootCallError::Unavailable(format!("Co-located Root {root} is disconnected"))
        })?;
        let (reply_tx, reply_rx) = oneshot::channel();
        sender.send(reply_tx).await.map_err(|_| {
            RootCallError::Unavailable(format!("Co-located Root {root} link closed"))
        })?;
        let stream = reply_rx.await.map_err(|_| {
            RootCallError::Unavailable(format!("Co-located Root {root} link closed"))
        })?;
        let stream = open_root_stream(Box::new(stream), root, channel).await?;
        let still_authorized = self
            .links
            .read()
            .unwrap()
            .get(root)
            .is_some_and(|entry| entry.generation == generation);
        if !still_authorized {
            return Err(RootCallError::Unavailable(format!(
                "Co-located Root {root} disconnected"
            )));
        }
        Ok(stream)
    }
}

pub(crate) struct CombinedRootRouter {
    local: Arc<LocalPeerRouter>,
    inner: Arc<dyn RootRouter>,
    online_tx: broadcast::Sender<String>,
}

impl CombinedRootRouter {
    pub(crate) fn new(local: Arc<LocalPeerRouter>, inner: Arc<dyn RootRouter>) -> Arc<Self> {
        let (online_tx, _) = broadcast::channel(64);
        let combined = Arc::new(Self {
            local: local.clone(),
            inner: inner.clone(),
            online_tx: online_tx.clone(),
        });
        let local_tx = online_tx.clone();
        let mut local_rx = local.subscribe_online();
        tokio::spawn(async move {
            loop {
                match local_rx.recv().await {
                    Ok(root) => {
                        let _ = local_tx.send(root);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        if let Some(mut inner_rx) = inner.subscribe_online() {
            tokio::spawn(async move {
                loop {
                    match inner_rx.recv().await {
                        Ok(root) => {
                            let _ = online_tx.send(root);
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        combined
    }
}

impl RootRouter for CombinedRootRouter {
    fn ingress_grant(&self) -> Option<RootIngressGrant> {
        self.inner.ingress_grant()
    }

    fn peers(&self) -> Vec<PeerRootSummary> {
        let mut by_root: BTreeMap<String, PeerRootSummary> = BTreeMap::new();
        for peer in self.inner.peers() {
            by_root.insert(peer.root_id.clone(), peer);
        }
        for peer in self.local.peers() {
            by_root.insert(peer.root_id.clone(), peer);
        }
        by_root.into_values().collect()
    }

    fn subscribe_online(&self) -> Option<broadcast::Receiver<String>> {
        Some(self.online_tx.subscribe())
    }

    fn call<'a>(
        &'a self,
        root: &'a str,
        endpoint: &'a str,
        method: &'a str,
        input: Value,
        attachments: Attachments,
        mutation: Option<Uuid>,
    ) -> Pin<Box<dyn Future<Output = Result<Value, RootCallError>> + Send + 'a>> {
        if self.local.has_route(root) {
            Box::pin(async move {
                self.local
                    .call(root, endpoint, method, input, attachments, mutation)
                    .await
            })
        } else {
            self.inner
                .call(root, endpoint, method, input, attachments, mutation)
        }
    }

    fn open_stream<'a>(
        &'a self,
        root: &'a str,
        channel: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<RootStream, RootCallError>> + Send + 'a>> {
        if self.local.has_route(root) {
            Box::pin(async move { self.local.open_stream(root, channel).await })
        } else {
            self.inner.open_stream(root, channel)
        }
    }
}

pub async fn open_root_stream(
    stream: RootStream,
    expected_root: &str,
    channel: &str,
) -> Result<RootStream, RootCallError> {
    let (read, mut write) = tokio::io::split(stream);
    wire::write(
        &mut write,
        &Opening {
            version: VERSION,
            epoch: None,
            client_instance: None,
            request: Request::OpenRootStream {
                channel: channel.to_owned(),
            },
        },
    )
    .await
    .map_err(RootCallError::Unavailable)?;
    tokio::io::AsyncWriteExt::flush(&mut write)
        .await
        .map_err(|error| RootCallError::Unavailable(error.to_string()))?;
    let mut reader = wire::Reader::new(read);
    match reader
        .read::<Response>()
        .await
        .map_err(RootCallError::Unavailable)?
    {
        Response::RootStream(Ok(state_domain)) if state_domain == expected_root => {
            Ok(Box::new(tokio::io::join(reader.inner, write)))
        }
        Response::RootStream(Ok(_)) => Err(RootCallError::Rejected(format!(
            "authenticated target did not publish Root {expected_root}"
        ))),
        Response::RootStream(Err(reason)) => Err(RootCallError::Rejected(reason)),
        Response::PeerAccessRevoked => Err(RootCallError::Rejected("peer access revoked".into())),
        _ => Err(RootCallError::Unavailable(
            "unexpected Root stream handshake response".into(),
        )),
    }
}

pub async fn call_root_client(
    client: &Client,
    endpoint: &str,
    method: &str,
    input: Value,
    attachments: Attachments,
    mutation: Option<Uuid>,
) -> Result<Value, RootCallError> {
    let mut call = client
        .call_with_id(
            endpoint,
            method.into(),
            input,
            attachments,
            mutation.unwrap_or_else(Uuid::new_v4),
        )
        .await
        .map_err(RootCallError::Unavailable)?;
    call.start().await.map_err(RootCallError::Unavailable)?;
    let first = call.receive().await.map_err(RootCallError::Unavailable)?;
    let reply = if mutation.is_some() && matches!(first, Reply::Prepared { .. }) {
        call.confirm(json!({"source":"enrolled_root"}))
            .await
            .map_err(RootCallError::Unavailable)?
    } else {
        first
    };
    match reply {
        Reply::Finished { result, cleanup } if mutation.is_none() => {
            cleanup.map_err(RootCallError::Unavailable)?;
            result.map_err(RootCallError::Rejected)
        }
        Reply::Mutation { reply, cleanup } => {
            cleanup.map_err(RootCallError::Unavailable)?;
            match reply.receipt {
                Receipt::Recorded {
                    outcome: OperationOutcome::Returned { result },
                    cleanup: OperationCleanup::Confirmed,
                } => match result {
                    OperationResult::Success { value } => Ok(value),
                    OperationResult::Failure { diagnostic } => {
                        Err(RootCallError::Rejected(diagnostic))
                    }
                },
                receipt => Err(RootCallError::Unavailable(format!(
                    "unsettled Root call: {receipt:?}"
                ))),
            }
        }
        Reply::Aborted { reason, cleanup } => {
            cleanup.map_err(RootCallError::Unavailable)?;
            Err(RootCallError::Rejected(reason))
        }
        reply => Err(RootCallError::Unavailable(format!(
            "unexpected Root reply: {reply:?}"
        ))),
    }
}
