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

use futures_util::future::BoxFuture;
use maka_host_runtime::application::host::Host;
use maka_remote_pairing::room_invite::RoomRoutes;
use maka_remote_transport::{PeerEndpoint, Result, RoomConnection};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{sync::OnceCell, task::JoinSet};
use tokio_util::sync::CancellationToken;

type DirectAlpnHandler =
    Arc<dyn Fn(RoomConnection) -> BoxFuture<'static, Result<()>> + Send + Sync>;

struct ListenerTask(Mutex<Option<tokio::task::JoinHandle<Result<()>>>>);

impl ListenerTask {
    fn new(handle: tokio::task::JoinHandle<Result<()>>) -> Self {
        Self(Mutex::new(Some(handle)))
    }

    fn take(&self) -> Option<tokio::task::JoinHandle<Result<()>>> {
        self.0.lock().unwrap().take()
    }
}

impl Drop for ListenerTask {
    fn drop(&mut self) {
        if let Some(handle) = self.0.get_mut().unwrap().take() {
            handle.abort();
        }
    }
}

/// Shared on-demand LAN/direct QUIC listener multiplexed by ALPN for Room and ModelShare
/// so direct-only sharing never allocates a separate UDP endpoint per protocol or share.
#[derive(Default)]
pub struct DirectAlpnListener {
    handlers: Arc<RwLock<HashMap<Vec<u8>, DirectAlpnHandler>>>,
    bound: OnceCell<(RoomRoutes, ListenerTask)>,
    stop: CancellationToken,
}

impl Drop for DirectAlpnListener {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl DirectAlpnListener {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn register<F, Fut>(&self, alpn: &[u8], handler: F)
    where
        F: Fn(RoomConnection) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<()>> + Send + 'static,
    {
        self.handlers
            .write()
            .unwrap()
            .insert(alpn.to_vec(), Arc::new(move |conn| Box::pin(handler(conn))));
    }

    pub fn stop(&self) {
        self.stop.cancel();
    }

    pub async fn shutdown(&self) {
        self.stop.cancel();
        self.handlers.write().unwrap().clear();
        if let Some((_, task)) = self.bound.get()
            && let Some(handle) = task.take()
        {
            match handle.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::debug!("Direct ALPN listener exited with error: {error}"),
                Err(error) => log::debug!("Direct ALPN listener task join failed: {error}"),
            }
        }
    }

    pub fn routes(&self) -> Option<RoomRoutes> {
        self.bound.get().map(|(routes, _)| routes.clone())
    }

    pub async fn ensure_routes(&self, host: &Host) -> Result<RoomRoutes> {
        let (routes, _) = self
            .bound
            .get_or_try_init(|| async {
                let alpns: Vec<Vec<u8>> = self.handlers.read().unwrap().keys().cloned().collect();
                if alpns.is_empty() {
                    return Err("no direct ALPN handlers registered".into());
                }
                let endpoint = PeerEndpoint::bind_direct(host.device_identity(), alpns).await?;
                let routes = RoomRoutes {
                    relays: Vec::new(),
                    direct_addrs: endpoint.addr().ip_addrs().copied().collect(),
                };
                routes.validate()?;
                const MAX_DIRECT_CONNECTIONS: usize = 128;
                let handlers = self.handlers.clone();
                let stop = self.stop.child_token();
                let handle = tokio::spawn(async move {
                    let mut connections = JoinSet::new();
                    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_DIRECT_CONNECTIONS));
                    loop {
                        tokio::select! {
                            () = stop.cancelled() => break,
                            incoming = endpoint.accept() => {
                                let incoming = incoming.ok_or("Direct ALPN endpoint closed")?;
                                let Ok(permit) = slots.clone().try_acquire_owned() else {
                                    incoming.refuse();
                                    continue;
                                };
                                let handlers = handlers.clone();
                                connections.spawn(async move {
                                    let _permit = permit;
                                    let conn = incoming.await?;
                                    let handler = handlers
                                        .read()
                                        .unwrap()
                                        .get(conn.alpn())
                                        .cloned();
                                    match handler {
                                        Some(handler) => handler(conn).await,
                                        None => {
                                            conn.close(0u32.into(), b"unsupported alpn");
                                            Ok(())
                                        }
                                    }
                                });
                            }
                            Some(result) = connections.join_next() => if let Err(error) = result? {
                                log::debug!("Direct ALPN connection ended: {error}");
                            }
                        }
                    }
                    endpoint.close().await;
                    if tokio::time::timeout(Duration::from_secs(5), async {
                        while let Some(result) = connections.join_next().await {
                            if let Ok(Err(error)) = result {
                                log::debug!("Direct ALPN connection ended during drain: {error}");
                            }
                        }
                    })
                    .await
                    .is_err()
                    {
                        connections.shutdown().await;
                    }
                    Ok(())
                });
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((
                    routes,
                    ListenerTask::new(handle),
                ))
            })
            .await?;
        Ok(routes.clone())
    }
}
