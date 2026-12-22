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

use super::RoomHome;
use futures_util::future::BoxFuture;
use maka_remote_transport::{
    Result, RoomConnection,
    mux::{Lane, RoomMux},
};
use maka_room_runtime::{LaneSpec, OpenLane, PackageRef};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};
use tokio::{fs::File, io::AsyncWriteExt};

pub trait SpacePlugin: Send + Sync {
    fn accepts(&self, spec: LaneSpec) -> bool;
    fn client_asset(&self, sha256: &[u8; 32]) -> Option<PathBuf>;
    fn serve<'a>(&'a self, open: OpenLane, lane: &'a mut Lane) -> BoxFuture<'a, Result<()>>;
}

pub(super) type Plugins = Arc<RwLock<HashMap<(PackageRef, String), Arc<dyn SpacePlugin>>>>;

impl RoomHome {
    pub fn register_plugin(
        &self,
        package: PackageRef,
        entry: String,
        plugin: Arc<dyn SpacePlugin>,
    ) {
        self.plugins
            .write()
            .unwrap()
            .insert((package, entry), plugin);
    }

    pub(super) async fn serve_plugins(self, connection: RoomConnection) -> Result<()> {
        let peer = hex::encode(connection.remote_id().as_bytes());
        RoomMux::serve(connection, move |open, offer| {
            let peer = peer.clone();
            let rooms = self.rooms();
            let plugins = self.plugins.clone();
            async move {
                let mut lease = match rooms.authorize_lane(peer, open.clone()).await {
                    Ok(lease) => lease,
                    Err(error)
                        if matches!(
                            error.underlying(),
                            maka_event_log::StoreError::SessionNotFound
                        ) =>
                    {
                        return offer.deny().await;
                    }
                    Err(error) => return Err(error.into()),
                };
                let plugin = plugins.read().unwrap().get(&lease.plugin).cloned();
                let Some(plugin) = plugin else {
                    return offer.deny().await;
                };
                let mut active = None;
                tokio::select! {
                    biased;
                    result = lease.revoked() => {
                        if let Some(Lane::Reliable(stream)) = &mut active {
                            stream.reset();
                        }
                        Ok(result?)
                    }
                    result = async {
                        if let LaneSpec::Bulk { sha256 } = open.spec {
                            let Some(path) = plugin.client_asset(&sha256) else {
                                return offer.deny().await;
                            };
                            return offer.send_bulk(&mut File::open(path).await?).await;
                        }
                        if !plugin.accepts(open.spec) {
                            return offer.deny().await;
                        }
                        let lane = active.insert(offer.accept().await?);
                        plugin.serve(open, lane).await
                    } => result,
                }
            }
        })
        .await
    }
}

pub struct PluginClient {
    pub(super) mux: RoomMux,
    pub(super) cache: PathBuf,
}

impl PluginClient {
    pub async fn open(&self, open: OpenLane) -> Result<Lane> {
        self.mux.open(open).await
    }

    pub async fn fetch(&self, open: OpenLane) -> Result<PathBuf> {
        let LaneSpec::Bulk { sha256 } = open.spec else {
            return Err("expected bulk lane".into());
        };
        let target = self.cache.join(hex::encode(sha256));
        let cached = target.clone();
        if tokio::task::spawn_blocking(move || cached_asset(&cached, sha256)).await?? {
            return Ok(target);
        }
        let mut stream = self.mux.bulk(open).await?;
        let cache = self.cache.clone();
        let (file, temp) = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&cache)?;
            tempfile::NamedTempFile::new_in(cache).map(|file| file.into_parts())
        })
        .await??;
        let mut file = File::from_std(file);
        let mut hash = Sha256::new();
        while let Some(chunk) = stream.read_chunk(64 * 1024).await? {
            hash.update(&chunk);
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        drop(file);
        if <[u8; 32]>::from(hash.finalize()) != sha256 {
            return Err("Room client SHA-256 mismatch".into());
        }
        tokio::task::spawn_blocking(move || match temp.persist_noclobber(&target) {
            Ok(()) => Result::Ok(target),
            Err(error)
                if matches!(
                    error.error.kind(),
                    ErrorKind::AlreadyExists | ErrorKind::PermissionDenied
                ) && cached_asset(&target, sha256)? =>
            {
                Ok(target)
            }
            Err(error) => Err(error.into()),
        })
        .await?
    }
}

fn cached_asset(cached: &Path, sha256: [u8; 32]) -> Result<bool> {
    let mut file = match std::fs::File::open(cached) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if <[u8; 32]>::from(hash.finalize()) != sha256 {
        return Err("Cached Room client SHA-256 mismatch".into());
    }
    Ok(true)
}
