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
use maka_config::ConfigurationStore;
use maka_host_runtime::application::{
    PeerRootSummary, RootRouter, RootStreamPeer, RootStreamRegistration,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const MODEL_CHANNEL: &str = "agent.remote_model";
pub(crate) const EXTERNAL_CHANNEL: &str = "agent.remote_external";

const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const STREAM_CHUNK_BYTES: usize = 1024 * 1024;
const CATALOG_CACHE_TTL: Duration = Duration::from_secs(60);
const CONVERSATION_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_CACHED_CONVERSATIONS: usize = 64;

#[derive(Clone)]
pub(crate) struct CachedPeerCatalog {
    pub native: Vec<ModelChoice>,
    pub external: Vec<ModelChoice>,
    pub fetched_at: Instant,
}

#[derive(Default)]
struct PeerCatalogs {
    cached: BTreeMap<String, CachedPeerCatalog>,
    refreshing: BTreeSet<String>,
}

impl PeerCatalogs {
    fn fresh(&self, root_id: &str) -> Option<&CachedPeerCatalog> {
        self.cached
            .get(root_id)
            .filter(|entry| entry.fetched_at.elapsed() < CATALOG_CACHE_TTL)
    }
}

#[derive(Default)]
pub(crate) struct RemoteInference {
    router: Option<Arc<dyn RootRouter>>,
    catalogs: Mutex<PeerCatalogs>,
    catalog_changes: tokio::sync::watch::Sender<()>,
    conversations: Mutex<BTreeMap<(String, Uuid), (Instant, maka_model::Conversation)>>,
    registrations: Mutex<Vec<RootStreamRegistration>>,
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
        let mut regs = self.registrations.lock().unwrap();
        if let Some(reg) = context.register_root_stream(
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
        ) {
            regs.push(reg);
        }
        if let Some(reg) = context.register_root_stream(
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
        ) {
            regs.push(reg);
        }
    }

    pub(crate) fn clear_handlers(&self) {
        self.registrations.lock().unwrap().clear();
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

    pub(crate) fn cached_catalog_fresh(&self, root_id: &str) -> Option<CachedPeerCatalog> {
        self.catalogs.lock().unwrap().fresh(root_id).cloned()
    }

    pub(crate) fn store_catalog(&self, root_id: String, entry: CachedPeerCatalog) {
        self.catalogs.lock().unwrap().cached.insert(root_id, entry);
    }

    pub(crate) fn catalog_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.catalog_changes.subscribe()
    }

    pub(crate) fn all_cached_catalogs(
        &self,
        peers: Vec<PeerRootSummary>,
        refresh: bool,
    ) -> (Vec<ModelChoice>, bool, Vec<PeerRootSummary>) {
        let mut choices = Vec::new();
        let mut pending = false;
        let mut work = Vec::new();
        let mut catalogs = self.catalogs.lock().unwrap();
        for peer in peers.into_iter().filter(|peer| peer.online) {
            if let Some(entry) = catalogs.cached.get(&peer.root_id) {
                choices.extend_from_slice(&entry.native);
                choices.extend_from_slice(&entry.external);
            }
            if catalogs.refreshing.contains(&peer.root_id) {
                pending = true;
            } else if refresh && catalogs.fresh(&peer.root_id).is_none() {
                catalogs.refreshing.insert(peer.root_id.clone());
                work.push(peer);
            }
        }
        (choices, pending || !work.is_empty(), work)
    }

    pub(crate) async fn refresh_catalog(
        self: Arc<Self>,
        router: Arc<dyn RootRouter>,
        peer: PeerRootSummary,
        stop: CancellationToken,
    ) {
        let root_id = peer.root_id;
        let mut refreshed = None;
        tokio::select! {
            biased;
            () = stop.cancelled() => {}
            result = tokio::time::timeout(
                Duration::from_secs(3),
                model::fetch_peer_catalog(&router, &root_id, &peer.name, true),
            ) => match result {
                Ok(Ok(catalog)) => refreshed = Some(catalog),
                Ok(Err(error)) => tracing::debug!(%root_id, %error, "Skipping peer model catalog"),
                Err(_) => tracing::debug!(%root_id, "Peer model catalog fetch timed out"),
            }
        }
        {
            let mut catalogs = self.catalogs.lock().unwrap();
            catalogs.refreshing.remove(&root_id);
            if let Some(catalog) = refreshed {
                catalogs.cached.insert(root_id, catalog);
            }
        }
        self.catalog_changes.send_replace(());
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
}
