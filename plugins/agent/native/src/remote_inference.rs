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

pub(crate) mod external;
pub(crate) mod model;
pub(crate) mod protocol;

use crate::owner::Owner;
use maka_agent_api::contract::ModelChoice;
use maka_agent_facts::configuration::policy::ShareScope;
use maka_config::ConfigurationStore;
use maka_host_runtime::application::{
    Attachments, ModelShareExecutionGuard, PeerRootSummary, RootCallError, RootRouter, RootStream,
    RootStreamPeer, RootStreamRegistration, ShareTarget,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const MODEL_CHANNEL: &str = "agent.remote_model";
pub(crate) const MODEL_CATALOG_CHANNEL: &str = "agent.remote_model_catalog";
pub(crate) const EXTERNAL_CHANNEL: &str = "agent.remote_external";

const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const STREAM_CHUNK_BYTES: usize = 1024 * 1024;
const CONVERSATION_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_CACHED_CONVERSATIONS: usize = 64;

pub(crate) struct PeerCatalog {
    pub choices: Vec<ModelChoice>,
    pub discovery: protocol::Discovery,
    pub digest: [u8; 32],
}

impl PeerCatalog {
    pub(crate) fn new(choices: Vec<ModelChoice>, discovery: protocol::Discovery) -> Self {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        let disc = match discovery {
            protocol::Discovery::Ready => 2u8,
            protocol::Discovery::Refreshing => 3u8,
            protocol::Discovery::Failed => 4u8,
        };
        hasher.update([disc]);
        if let Ok(bytes) = serde_json::to_vec(&choices) {
            hasher.update(&bytes);
        }
        Self {
            choices,
            discovery,
            digest: hasher.finalize().into(),
        }
    }
}

/// Inference-only router combining directory/co-located peers with cross-server model share sources.
/// Isolated from Host.root_router() so share sources never appear in SessionList or cross-root RPCs.
pub(crate) struct InferenceRouter {
    base: Option<Arc<dyn RootRouter>>,
    shares: Option<Arc<dyn RootRouter>>,
    online_tx: tokio::sync::broadcast::Sender<String>,
}

impl InferenceRouter {
    pub(crate) fn combine(
        base: Option<Arc<dyn RootRouter>>,
        shares: Option<Arc<dyn RootRouter>>,
    ) -> Option<Arc<dyn RootRouter>> {
        match (base, shares) {
            (None, None) => None,
            (Some(base), None) => Some(base),
            (base, Some(shares)) => {
                let (online_tx, _) = tokio::sync::broadcast::channel(64);
                if let Some(ref base) = base
                    && let Some(mut rx) = base.subscribe_online()
                {
                    let tx = online_tx.clone();
                    tokio::spawn(async move {
                        loop {
                            match rx.recv().await {
                                Ok(root) => {
                                    let _ = tx.send(root);
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    continue;
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    });
                }
                if let Some(mut rx) = shares.subscribe_online() {
                    let tx = online_tx.clone();
                    tokio::spawn(async move {
                        loop {
                            match rx.recv().await {
                                Ok(root) => {
                                    let _ = tx.send(root);
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    continue;
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    });
                }
                Some(Arc::new(Self {
                    base,
                    shares: Some(shares),
                    online_tx,
                }))
            }
        }
    }
}

impl RootRouter for InferenceRouter {
    fn peers(&self) -> Vec<PeerRootSummary> {
        let mut peers = self.base.as_ref().map(|r| r.peers()).unwrap_or_default();
        if let Some(shares) = &self.shares {
            peers.extend(shares.peers());
        }
        peers
    }

    fn subscribe_online(&self) -> Option<tokio::sync::broadcast::Receiver<String>> {
        Some(self.online_tx.subscribe())
    }

    fn call<'a>(
        &'a self,
        root: &'a str,
        endpoint: &'a str,
        method: &'a str,
        input: serde_json::Value,
        attachments: Attachments,
        mutation: Option<Uuid>,
    ) -> futures_util::future::BoxFuture<'a, Result<serde_json::Value, RootCallError>> {
        if root.starts_with("share:") {
            return Box::pin(async {
                Err(RootCallError::Rejected(
                    "cross-root RPC is not permitted on model share sources".into(),
                ))
            });
        }
        match &self.base {
            Some(base) => base.call(root, endpoint, method, input, attachments, mutation),
            None => Box::pin(async {
                Err(RootCallError::Unavailable(
                    "Root RPC router unavailable".into(),
                ))
            }),
        }
    }

    fn open_stream<'a>(
        &'a self,
        root: &'a str,
        channel: &'a str,
    ) -> futures_util::future::BoxFuture<'a, Result<RootStream, RootCallError>> {
        if root.starts_with("share:") {
            match &self.shares {
                Some(shares) => shares.open_stream(root, channel),
                None => Box::pin(async {
                    Err(RootCallError::Unavailable(
                        "model share router unavailable".into(),
                    ))
                }),
            }
        } else {
            match &self.base {
                Some(base) => base.open_stream(root, channel),
                None => Box::pin(async {
                    Err(RootCallError::Unavailable(
                        "peer Root router unavailable".into(),
                    ))
                }),
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct RemoteInference {
    router: Option<Arc<dyn RootRouter>>,
    catalogs: Mutex<BTreeMap<String, watch::Receiver<Option<PeerCatalog>>>>,
    catalog_changes: watch::Sender<()>,
    conversations: Mutex<BTreeMap<(String, Uuid), (Instant, maka_model::Conversation)>>,
    registrations: Mutex<Option<(RootStreamRegistration, RootStreamRegistration)>>,
}

impl RemoteInference {
    pub(crate) fn new(router: Option<Arc<dyn RootRouter>>) -> Arc<Self> {
        Arc::new(Self {
            router,
            ..Self::default()
        })
    }

    pub(crate) fn router(&self) -> Option<Arc<dyn RootRouter>> {
        self.router.clone()
    }

    pub(crate) fn subscribe_online(&self) -> Option<tokio::sync::broadcast::Receiver<String>> {
        self.router
            .as_ref()
            .and_then(|router| router.subscribe_online())
    }

    pub(crate) fn peers(&self) -> Vec<PeerRootSummary> {
        self.router
            .as_ref()
            .map(|router| router.peers())
            .unwrap_or_default()
    }

    pub(crate) fn peer_name(&self, root_id: &str) -> Option<String> {
        self.peers()
            .into_iter()
            .find(|peer| peer.root_id == root_id)
            .map(|peer| peer.name)
    }

    pub(crate) fn install_handlers(
        self: &Arc<Self>,
        context: &maka_host_runtime::application::NativeContext,
        owner: Weak<Owner>,
    ) {
        let model_owner = owner.clone();
        let external_owner = owner;
        let mut registrations = self.registrations.lock().unwrap();
        let model = context.register_root_stream(
            MODEL_CHANNEL,
            Arc::new(move |peer: RootStreamPeer, stream, cancel| {
                let owner = model_owner.clone();
                Box::pin(async move {
                    let Some(owner) = owner.upgrade() else {
                        return;
                    };
                    model::handle_model_stream(owner, peer, stream, cancel).await;
                })
            }),
        );
        let external = context.register_root_stream(
            EXTERNAL_CHANNEL,
            Arc::new(move |peer: RootStreamPeer, stream, cancel| {
                let owner = external_owner.clone();
                Box::pin(async move {
                    let Some(owner) = owner.upgrade() else {
                        return;
                    };
                    external::handle_external_stream(owner, peer, stream, cancel).await;
                })
            }),
        );
        *registrations = model.zip(external);
    }

    pub(crate) fn clear_handlers(&self) {
        self.registrations.lock().unwrap().take();
    }

    pub(crate) fn get_or_create_conversation(
        &self,
        source_root: &str,
        conversation_id: Uuid,
    ) -> maka_model::Conversation {
        let now = Instant::now();
        let mut guard = self.conversations.lock().unwrap();
        guard.retain(|_, (last_used, _)| {
            now.saturating_duration_since(*last_used) < CONVERSATION_TTL
        });
        let key = (source_root.to_owned(), conversation_id);
        if let Some((last_used, conv)) = guard.get_mut(&key) {
            *last_used = now;
            return conv.clone();
        }
        if guard.len() >= MAX_CACHED_CONVERSATIONS
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, (last_used, _))| *last_used)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        let conv = maka_model::Conversation::default();
        guard.insert(key, (now, conv.clone()));
        conv
    }

    pub(crate) fn catalog_changes(&self) -> watch::Receiver<()> {
        self.catalog_changes.subscribe()
    }

    pub(crate) fn fingerprint(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};

        let mut peers = self.peers();
        peers.sort_by(|a, b| a.root_id.cmp(&b.root_id));
        let catalogs = self.catalogs.lock().unwrap();
        let mut hasher = Sha256::new();
        for peer in &peers {
            hasher.update(peer.root_id.as_bytes());
            hasher.update(b"\0");
            hasher.update(peer.name.as_bytes());
            hasher.update(b"\0");
            hasher.update([u8::from(peer.online)]);
            if peer.online
                && let Some(rx) = catalogs.get(&peer.root_id)
            {
                match rx.borrow().as_ref() {
                    None => hasher.update([1u8]),
                    Some(page) => {
                        hasher.update([2u8]);
                        hasher.update(page.digest);
                    }
                }
            } else {
                hasher.update([0u8]);
            }
        }
        hasher.finalize().into()
    }

    pub(crate) fn catalog(
        self: &Arc<Self>,
        owner: &Owner,
        peer: &PeerRootSummary,
        refresh: bool,
    ) -> Option<watch::Receiver<Option<PeerCatalog>>> {
        let mut catalogs = self.catalogs.lock().unwrap();
        let cached = catalogs.get(&peer.root_id);
        if !refresh {
            return cached.cloned();
        }
        if let Some(rx) = cached
            && rx
                .borrow()
                .as_ref()
                .is_none_or(|page| page.discovery != protocol::Discovery::Failed)
        {
            return Some(rx.clone());
        }
        let router = self.router()?;
        let (tx, rx) = watch::channel(None);
        catalogs.insert(peer.root_id.clone(), rx.clone());
        let remote = self.clone();
        let peer = peer.clone();
        owner.background(move |stop| async move {
            tokio::select! {
                () = stop.cancelled() => {},
                () = tx.closed() => return,
                result = model::watch_peer_catalog(&router, &peer, &tx, &remote.catalog_changes) => {
                    if let Err(error) = result {
                        tracing::debug!(root_id = %peer.root_id, %error, "Remote model catalog closed");
                    }
                }
            }
            tx.send_replace(None);
            let mut catalogs = remote.catalogs.lock().unwrap();
            if let Some(current) = catalogs.get(&peer.root_id)
                && current.same_channel(&tx.subscribe())
            {
                catalogs.remove(&peer.root_id);
                drop(catalogs);
                remote.catalog_changes.send_replace(());
            }
        });
        Some(rx)
    }
}

/// Cancel an active remote execution if RuntimePolicy disables sharing while it is in flight.
/// Callers subscribe before reading the admission snapshot so updates between check and watch are never missed.
pub(crate) fn spawn_policy_cancel_guard(
    configuration: Arc<ConfigurationStore>,
    mut rx: tokio::sync::watch::Receiver<u64>,
    co_located: bool,
    is_external: bool,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                changed = rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    if let Ok(snapshot) = configuration.runtime_policy().await {
                        let policy = snapshot.policy.remote_model_sharing;
                        let allowed = if is_external {
                            policy.allows_external(co_located)
                        } else {
                            policy.allows_models(co_located)
                        };
                        if !allowed {
                            cancel.cancel();
                            break;
                        }
                    }
                }
            }
        }
    })
}

pub(crate) enum PeerExecutionGuard {
    Server {
        cancel: CancellationToken,
        task: Option<tokio::task::JoinHandle<()>>,
    },
    ModelShare {
        guard: ModelShareExecutionGuard,
    },
}

impl PeerExecutionGuard {
    pub(crate) fn token(&self) -> CancellationToken {
        match self {
            Self::Server { cancel, .. } => cancel.clone(),
            Self::ModelShare { guard } => guard.token().clone(),
        }
    }

    pub(crate) async fn finish(mut self) {
        match &mut self {
            Self::Server { cancel, task } => {
                cancel.cancel();
                if let Some(handle) = task.take() {
                    let _ = handle.await;
                }
            }
            Self::ModelShare { guard } => {
                guard.token().cancel();
            }
        }
    }
}

pub(crate) async fn resolve_peer_scope(
    configuration: &ConfigurationStore,
    peer: &RootStreamPeer,
) -> Result<ShareScope, String> {
    match peer {
        RootStreamPeer::Server { co_located, .. } => {
            let snapshot = configuration
                .runtime_policy()
                .await
                .map_err(|_| "configuration unavailable on provider Host".to_owned())?;
            Ok(snapshot
                .policy
                .remote_model_sharing
                .effective_scope(*co_located))
        }
        RootStreamPeer::ModelShare { lease, .. } => lease
            .current_scope()
            .ok_or_else(|| "model share has been revoked or expired".to_owned()),
    }
}

pub(crate) async fn admit_peer_execution(
    configuration: &Arc<ConfigurationStore>,
    peer: &RootStreamPeer,
    target: ShareTarget,
    parent_cancel: &CancellationToken,
) -> Result<PeerExecutionGuard, String> {
    match peer {
        RootStreamPeer::Server { co_located, .. } => {
            let policy_rx = configuration.subscribe_runtime_policy();
            let snapshot = configuration
                .runtime_policy()
                .await
                .map_err(|_| "configuration unavailable on provider Host".to_owned())?;
            let scope = snapshot
                .policy
                .remote_model_sharing
                .effective_scope(*co_located);
            let (allowed, is_external, denied_msg) = match &target {
                ShareTarget::Model {
                    connection_id,
                    model_id,
                } => (
                    scope.allows_model(connection_id, model_id),
                    false,
                    "remote model sharing is disabled on this Host",
                ),
                ShareTarget::External { runtime } => (
                    scope.allows_external(runtime),
                    true,
                    "remote external agent sharing is disabled on this Host",
                ),
            };
            if !allowed {
                return Err(denied_msg.to_owned());
            }
            let exec_cancel = parent_cancel.child_token();
            let task = spawn_policy_cancel_guard(
                configuration.clone(),
                policy_rx,
                *co_located,
                is_external,
                exec_cancel.clone(),
            );
            Ok(PeerExecutionGuard::Server {
                cancel: exec_cancel,
                task: Some(task),
            })
        }
        RootStreamPeer::ModelShare { lease, .. } => {
            let guard = lease.register_execution(target, parent_cancel.child_token())?;
            Ok(PeerExecutionGuard::ModelShare { guard })
        }
    }
}

/// Strip Inference Host upstream URLs (such as reqwest `for url (...)` suffixes) before returning
/// diagnostics across host boundaries.
pub(crate) fn sanitize_remote_error_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(idx) = rest.find(" for url (") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + " for url (".len()..];
        if let Some(end) = after.find(')') {
            rest = &after[end + 1..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    let mut redacted = String::with_capacity(out.len());
    let mut slice = out.as_str();
    loop {
        let next_http = slice.find("http://");
        let next_https = slice.find("https://");
        let pos = match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some(idx) = pos else {
            redacted.push_str(slice);
            break;
        };
        redacted.push_str(&slice[..idx]);
        redacted.push_str("[redacted-url]");
        let tail = &slice[idx..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '}' | '"' | '\'' | ','))
            .unwrap_or(tail.len());
        slice = &tail[end..];
    }
    redacted
}

/// Cancel-safe length-prefixed frame reader that preserves partial header/body progress across
/// `tokio::select!` cancellations.
pub(crate) struct FrameReader<R> {
    inner: R,
    len_buf: [u8; 4],
    len_read: usize,
    body: Vec<u8>,
    body_read: usize,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            len_buf: [0u8; 4],
            len_read: 0,
            body: Vec::new(),
            body_read: 0,
        }
    }

    pub(crate) async fn read_blob(&mut self) -> io::Result<Option<Vec<u8>>> {
        while self.len_read < 4 {
            let n = self.inner.read(&mut self.len_buf[self.len_read..]).await?;
            if n == 0 {
                if self.len_read == 0 {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "remote stream ended mid-header",
                ));
            }
            self.len_read += n;
        }
        let len = u32::from_be_bytes(self.len_buf) as usize;
        if len > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "remote frame exceeds size limit",
            ));
        }
        if self.body.len() != len {
            self.body.resize(len, 0);
            self.body_read = 0;
        }
        while self.body_read < len {
            let n = self.inner.read(&mut self.body[self.body_read..]).await?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "remote stream ended mid-frame",
                ));
            }
            self.body_read += n;
        }
        self.len_read = 0;
        self.body_read = 0;
        Ok(Some(std::mem::take(&mut self.body)))
    }

    pub(crate) async fn read_frame<T: DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        let Some(bytes) = self.read_blob().await? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
    }

    /// Receive a chunked binary payload (sequence of non-empty blobs terminated by a 0-length blob)
    /// and stream it directly to `dest_path`, returning total bytes written.
    pub(crate) async fn read_chunked_file(&mut self, dest_path: &Path) -> io::Result<u64> {
        let mut file = tokio::fs::File::create(dest_path).await?;
        let mut total = 0u64;
        loop {
            let Some(chunk) = self.read_blob().await? else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "remote chunked file truncated",
                ));
            };
            if chunk.is_empty() {
                break;
            }
            file.write_all(&chunk).await?;
            total = total.saturating_add(chunk.len() as u64);
        }
        file.flush().await?;
        Ok(total)
    }
}

pub(crate) async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> io::Result<()> {
    let encoded = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    write_blob(writer, &encoded).await
}

pub(crate) async fn write_blob<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
) -> io::Result<()> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "remote frame exceeds size limit",
        ));
    }
    let len = u32::try_from(bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame too large"))?;
    writer.write_u32(len).await?;
    writer.write_all(bytes).await?;
    writer.flush().await
}

pub(crate) async fn write_frame_cancellable<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let encoded = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    write_blob_cancellable(writer, &encoded, cancel).await
}

pub(crate) async fn write_blob_cancellable<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: &[u8],
    cancel: &CancellationToken,
) -> io::Result<()> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "remote write cancelled",
        )),
        res = write_blob(writer, bytes) => res,
    }
}

/// Stream a file of arbitrary size as 1 MiB blobs terminated by a 0-length sentinel blob.
pub(crate) async fn write_chunked_file<W: AsyncWrite + Unpin>(
    writer: &mut W,
    path: &Path,
) -> io::Result<()> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        write_blob(writer, &buf[..n]).await?;
    }
    write_blob(writer, &[]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_reader_is_cancel_safe_across_select_mid_header_and_body() {
        let (mut client, server) = tokio::io::duplex(64);
        let mut reader = FrameReader::new(server);
        let payload = serde_json::json!({ "ok": true, "seq": 42 });
        let bytes = serde_json::to_vec(&payload).unwrap();
        let len = (bytes.len() as u32).to_be_bytes();

        // Drip only 2 header bytes, cancel select! early, then drip remaining header + partial body.
        client.write_all(&len[..2]).await.unwrap();
        let wake = tokio::sync::Notify::new();
        wake.notify_one();
        tokio::select! {
            biased;
            _ = reader.read_frame::<serde_json::Value>() => panic!("incomplete header must not resolve"),
            () = wake.notified() => {}
        }

        client.write_all(&len[2..]).await.unwrap();
        client.write_all(&bytes[..4]).await.unwrap();
        wake.notify_one();
        tokio::select! {
            biased;
            _ = reader.read_frame::<serde_json::Value>() => panic!("incomplete body must not resolve"),
            () = wake.notified() => {}
        }

        client.write_all(&bytes[4..]).await.unwrap();
        let decoded: serde_json::Value = reader.read_frame().await.unwrap().unwrap();
        assert_eq!(decoded, payload);
    }

    #[tokio::test]
    async fn chunked_file_roundtrips_multi_chunk_payload() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.bin");
        let dst = dir.path().join("dst.bin");
        let data: Vec<u8> = (0..(STREAM_CHUNK_BYTES * 2 + 12345))
            .map(|i| (i % 251) as u8)
            .collect();
        tokio::fs::write(&src, &data).await.unwrap();

        let (mut w, r) = tokio::io::duplex(128 * 1024);
        let src_clone = src.clone();
        let writer = tokio::spawn(async move { write_chunked_file(&mut w, &src_clone).await });
        let mut reader = FrameReader::new(r);
        let written = reader.read_chunked_file(&dst).await.unwrap();
        writer.await.unwrap().unwrap();

        assert_eq!(written as usize, data.len());
        assert_eq!(tokio::fs::read(&dst).await.unwrap(), data);
    }

    #[test]
    fn sanitize_remote_error_strips_upstream_urls() {
        let raw = "error sending request for url (http://10.0.0.5:8080/v1/images/generations): connection refused";
        let clean = sanitize_remote_error_message(raw);
        assert!(!clean.contains("10.0.0.5"), "{clean}");
        assert!(!clean.contains("http://"), "{clean}");
        assert!(clean.contains("connection refused"), "{clean}");

        let raw2 = "upstream failed at https://internal.corp.local/v1/chat?key=1";
        let clean2 = sanitize_remote_error_message(raw2);
        assert!(!clean2.contains("internal.corp.local"), "{clean2}");
        assert!(clean2.contains("[redacted-url]"), "{clean2}");
    }

    #[test]
    fn peer_catalog_failed_discovery_retains_native_choices_and_distinct_digest() {
        let choice = ModelChoice {
            host_root_id: Some("peer-b".into()),
            host_name: Some("Host B".into()),
            provider_id: Some("openai".into()),
            service_tiers: vec![],
            selection: maka_agent_facts::executor::BackendPreference::Model {
                host_root_id: Some("peer-b".into()),
                connection_id: "conn-b".into(),
                model_id: "gpt-5".into(),
                service_tier: None,
                thinking_level: None,
            },
            aliases: vec![],
            source_name: "OpenAI".into(),
            label: "GPT-5".into(),
            thinking_levels: vec!["high".into()],
            default_thinking_level: None,
        };
        let failed_page = PeerCatalog::new(vec![choice.clone()], protocol::Discovery::Failed);
        let ready_page = PeerCatalog::new(vec![choice], protocol::Discovery::Ready);
        assert_ne!(failed_page.digest, ready_page.digest);
        assert_eq!(failed_page.choices.len(), 1);

        let remote = RemoteInference::new(None);
        let (_tx, rx) = watch::channel(Some(failed_page));
        remote.catalogs.lock().unwrap().insert("peer-b".into(), rx);
        let cached = remote
            .catalogs
            .lock()
            .unwrap()
            .get("peer-b")
            .cloned()
            .expect("cached channel");
        assert!(matches!(
            cached.borrow().as_ref().unwrap().discovery,
            protocol::Discovery::Failed
        ));
        assert_eq!(cached.borrow().as_ref().unwrap().choices.len(), 1);
    }
}
