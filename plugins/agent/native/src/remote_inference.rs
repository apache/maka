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
use maka_host_runtime::application::{
    PeerRootSummary, RootRouter, RootStreamPeer, RootStreamRegistration,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use uuid::Uuid;

pub(crate) const MODEL_CHANNEL: &str = "agent.remote_model";
pub(crate) const EXTERNAL_CHANNEL: &str = "agent.remote_external";

const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const CATALOG_CACHE_TTL: Duration = Duration::from_secs(60);
const CONVERSATION_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_CACHED_CONVERSATIONS: usize = 64;

#[derive(Clone)]
pub(crate) struct CachedPeerCatalog {
    pub native: Vec<ModelChoice>,
    pub external: Vec<ModelChoice>,
    pub fetched_at: Instant,
}

pub(crate) struct RemoteInference {
    router: Option<Arc<dyn RootRouter>>,
    catalog_cache: Mutex<BTreeMap<String, CachedPeerCatalog>>,
    conversations: Mutex<BTreeMap<(String, Uuid), (Instant, maka_model::Conversation)>>,
    registrations: Mutex<Vec<RootStreamRegistration>>,
}

impl RemoteInference {
    pub(crate) fn new(router: Option<Arc<dyn RootRouter>>) -> Arc<Self> {
        Arc::new(Self {
            router,
            catalog_cache: Mutex::new(BTreeMap::new()),
            conversations: Mutex::new(BTreeMap::new()),
            registrations: Mutex::new(Vec::new()),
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

    pub(crate) fn cached_catalog(&self, root_id: &str) -> Option<CachedPeerCatalog> {
        self.catalog_cache.lock().unwrap().get(root_id).cloned()
    }

    pub(crate) fn cached_catalog_fresh(&self, root_id: &str) -> Option<CachedPeerCatalog> {
        let guard = self.catalog_cache.lock().unwrap();
        let entry = guard.get(root_id)?;
        (entry.fetched_at.elapsed() < CATALOG_CACHE_TTL).then(|| entry.clone())
    }

    pub(crate) fn store_catalog(&self, root_id: String, entry: CachedPeerCatalog) {
        self.catalog_cache.lock().unwrap().insert(root_id, entry);
    }

    pub(crate) fn all_cached_catalogs(&self) -> BTreeMap<String, CachedPeerCatalog> {
        self.catalog_cache.lock().unwrap().clone()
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

pub(crate) async fn read_frame<R: AsyncRead + Unpin, T: DeserializeOwned>(
    reader: &mut R,
) -> io::Result<Option<T>> {
    let Some(bytes) = read_blob(reader).await? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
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

pub(crate) async fn read_blob<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf[..1]).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    reader.read_exact(&mut len_buf[1..]).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "remote frame exceeds size limit",
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(Some(buf))
}
