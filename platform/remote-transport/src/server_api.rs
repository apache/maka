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

use crate::{PeerEndpoint, Relay, Result};
use hyper::{Request, client::conn::http1, header::HOST};
use hyper_util::rt::TokioIo;
use iroh::endpoint::Connection;
use maka_remote_pairing::{DeviceIdentity, DevicePublicKey, RelayEndpoint, parse_peer_id};
use reqwest::{Body, RequestBuilder, Response, Url};
use std::time::Duration;
use tokio::{
    io::join,
    sync::Mutex,
    time::{Instant, timeout_at},
};

pub const SERVER_API_ALPN: &[u8] = b"maka-server-api/v1";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProfile {
    pub control_peer_id: String,
    pub control_relays: Vec<RelayEndpoint>,
}

impl ServerProfile {
    pub fn target(&self) -> Result<ServerRelayTarget> {
        Ok(ServerRelayTarget {
            server_peer_id: self.control_peer_id.clone(),
            relays: self
                .control_relays
                .iter()
                .map(|route| Relay::new(route, None, None))
                .collect::<Result<_>>()?,
            relay_only: true,
        })
    }

    pub fn locator(&self) -> Result<String> {
        let mut url = Url::parse("maka://server/v1")?;
        self.append_to(&mut url)?;
        Ok(url.into())
    }

    pub fn append_to(&self, url: &mut Url) -> Result<()> {
        url.query_pairs_mut()
            .append_pair("controlPeerId", &self.control_peer_id)
            .append_pair(
                "controlRelays",
                &serde_json::to_string(&self.control_relays)?,
            );
        Ok(())
    }

    pub fn from_url(input: &str) -> Result<Option<Self>> {
        if !input.starts_with("maka://server/") {
            return Ok(None);
        }
        let url = Url::parse(input)?;
        if url.path() != "/v1" {
            return Err("unsupported Maka Server link".into());
        }
        let mut peer = None;
        let mut relays = None;
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "controlPeerId" => peer = Some(value.into_owned()),
                "controlRelays" => relays = Some(serde_json::from_str(&value)?),
                _ => {}
            }
        }
        match (peer, relays) {
            (Some(control_peer_id), Some(control_relays)) => Ok(Some(Self {
                control_peer_id,
                control_relays,
            })),
            (None, None) => Ok(None),
            _ => Err("incomplete Maka Server control route".into()),
        }
    }
}

pub struct ServerInvitation {
    pub server_url: String,
    pub server_urls: Vec<String>,
    pub token: String,
    pub cert_sha256: Option<String>,
}

impl ServerInvitation {
    pub fn parse(uri: &str) -> Result<Self> {
        let link = Url::parse(uri)?;
        if link.scheme() != "maka" || link.host_str() != Some("server") || link.path() != "/v1" {
            return Err("invalid Maka Server invitation".into());
        }
        let field = |key: &str| {
            link.query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
        };
        Ok(Self {
            server_url: match ServerProfile::from_url(uri)? {
                Some(profile) => profile.locator()?,
                None => field("url").ok_or("missing server URL")?,
            },
            server_urls: link
                .query_pairs()
                .filter(|(k, _)| k == "alt")
                .map(|(_, v)| v.into_owned())
                .collect(),
            token: field("invite").ok_or("missing invitation token")?,
            cert_sha256: field("pin"),
        })
    }
}

pub struct ServerRelayTarget {
    pub server_peer_id: String,
    pub relays: Vec<Relay>,
    pub relay_only: bool,
}

pub struct ServerApiRelayTransport {
    endpoint: PeerEndpoint,
    server: DevicePublicKey,
    connection: Mutex<Option<Connection>>,
}

impl ServerApiRelayTransport {
    pub async fn bind(target: ServerRelayTarget) -> Result<Self> {
        let server = parse_peer_id(&target.server_peer_id)?;
        let endpoint = PeerEndpoint::bind(
            &DeviceIdentity::generate()?,
            &target.relays,
            target.relay_only,
        )
        .await?;
        Ok(Self {
            endpoint,
            server,
            connection: Mutex::new(None),
        })
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
    }

    pub fn request_client(&self) -> Result<reqwest::Client> {
        request_client()
    }

    pub fn origin(&self) -> Url {
        Url::parse(&format!("maka://{}/", self.server)).expect("canonical peer ID")
    }

    async fn connection(&self, replace_stable_id: Option<usize>) -> Result<(Connection, bool)> {
        let mut slot = self.connection.lock().await;
        if let Some(conn) = &*slot
            && conn.close_reason().is_none()
            && replace_stable_id != Some(conn.stable_id())
        {
            return Ok((conn.clone(), true));
        }
        let conn = self
            .endpoint
            .connect_relay_alpn(&self.server, SERVER_API_ALPN)
            .await?;
        *slot = Some(conn.clone());
        Ok((conn, false))
    }

    pub async fn send(
        &self,
        request: RequestBuilder,
        default_timeout: Duration,
    ) -> Result<Response> {
        let request = request.build().map_err(reqwest::Error::without_url)?;
        let deadline = Instant::now() + request.timeout().copied().unwrap_or(default_timeout);
        let mut request: Request<Body> = request.try_into().map_err(reqwest::Error::without_url)?;
        *request.uri_mut() = request
            .uri()
            .path_and_query()
            .expect("API path")
            .clone()
            .into();
        request
            .headers_mut()
            .entry(HOST)
            .or_insert(self.server.to_string().parse()?);
        timeout_at(deadline, async {
            let (conn, cached) = self.connection(None).await?;
            let (send, recv) = match conn.open_bi().await {
                Ok(stream) => stream,
                Err(_) if cached => {
                    let (fresh, _) = self.connection(Some(conn.stable_id())).await?;
                    fresh.open_bi().await?
                }
                Err(error) => return Err(error.into()),
            };
            let (mut sender, driver) = http1::handshake(TokioIo::new(join(recv, send))).await?;
            tokio::spawn(async move {
                match timeout_at(deadline, driver.with_upgrades()).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::debug!(%error, "Maka Server control stream closed"),
                    Err(_) => tracing::debug!("Maka Server control stream timed out"),
                }
            });
            let response = sender.send_request(request).await?;
            Ok(response.map(Body::wrap).into())
        })
        .await?
    }
}

fn request_client() -> Result<reqwest::Client> {
    let tls = rustls::ClientConfig::builder_with_provider(crate::tls::provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .no_proxy()
        .use_preconfigured_tls(tls)
        .build()?)
}

impl Drop for ServerApiRelayTransport {
    fn drop(&mut self) {
        let endpoint = self.endpoint.endpoint.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                endpoint.close().await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn request_client_builds_without_global_crypto_provider() {
        super::request_client().unwrap();
    }
}
