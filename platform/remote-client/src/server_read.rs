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

use crate::{RegisteredRootId, ServerDirectorySnapshot};
use maka_remote_pairing::valid_relay_bearer;
use maka_remote_transport::TlsTrust;
use reqwest::{Client, RequestBuilder, StatusCode, Url, redirect::Policy};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{net::IpAddr, time::Duration};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ServerReadError {
    #[error("Maka Server URL must be an HTTPS origin or a loopback HTTP origin")]
    InvalidOrigin,
    #[error("Maka Server custom TLS trust requires HTTPS")]
    InsecureTrust,
    #[error("Maka Server TLS configuration failed")]
    Tls(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("invalid Maka Server Bearer token")]
    InvalidToken,
    #[error("invalid mirror session ID")]
    InvalidSessionId,
    #[error("Maka Server returned {0}")]
    Status(StatusCode),
    #[error("Maka Server HTTP request failed")]
    Http(#[source] reqwest::Error),
    #[error("invalid Maka Server JSON")]
    Json(#[from] serde_json::Error),
    #[error("Maka Server JSON decoding task failed")]
    DecodeTask(#[from] tokio::task::JoinError),
}

#[derive(Debug, Default)]
pub struct MirrorReadFilter<'a> {
    pub repo_identity: Option<&'a str>,
    pub root_id: Option<&'a RegisteredRootId>,
    /// Pass the previous page's `nextCursor` when it contains a cursor.
    pub cursor: Option<&'a Value>,
    pub limit: Option<u32>,
}

/// Authenticated GET access to the Maka Server directory and read-only mirror.
pub struct MakaServerReadClient {
    origin: Url,
    http: Client,
}

impl MakaServerReadClient {
    pub fn new(server_url: &str, trust: TlsTrust) -> Result<Self, ServerReadError> {
        let origin = Url::parse(server_url).map_err(|_| ServerReadError::InvalidOrigin)?;
        let host = origin.host_str().ok_or(ServerReadError::InvalidOrigin)?;
        if !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
            || origin.path() != "/"
        {
            return Err(ServerReadError::InvalidOrigin);
        }
        match origin.scheme() {
            "https" => {}
            "http"
                if host == "localhost"
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback()) =>
            {
                if trust != TlsTrust::System {
                    return Err(ServerReadError::InsecureTrust);
                }
            }
            _ => return Err(ServerReadError::InvalidOrigin),
        }
        let tls = trust.client_config(&origin).map_err(ServerReadError::Tls)?;
        let http = Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .tls_backend_preconfigured(tls)
            .build()
            .map_err(http_error)?;
        Ok(Self { origin, http })
    }

    pub async fn directory(&self, token: &str) -> Result<ServerDirectorySnapshot, ServerReadError> {
        Self::json(self.get(token, &["directory"], [])?).await
    }

    pub async fn mirror_projects(&self, token: &str) -> Result<Value, ServerReadError> {
        Self::json(self.get(token, &["mirror", "projects"], [])?).await
    }

    pub async fn mirror_sessions(
        &self,
        token: &str,
        filter: MirrorReadFilter<'_>,
    ) -> Result<Value, ServerReadError> {
        let cursor = filter.cursor.map(Value::to_string);
        let limit = filter.limit.map(|value| value.to_string());
        Self::json(self.get(
            token,
            &["mirror", "sessions"],
            [
                ("repo_identity", filter.repo_identity),
                ("root_id", filter.root_id.map(RegisteredRootId::as_str)),
                ("cursor", cursor.as_deref()),
                ("limit", limit.as_deref()),
            ],
        )?)
        .await
    }

    /// Pass the previous page's non-null `nextCursor` to resume the transcript.
    /// A history change expires the cursor (409). A message that exceeds an empty page returns 413.
    pub async fn mirror_transcript(
        &self,
        token: &str,
        root: &RegisteredRootId,
        session: &str,
        cursor: Option<&Value>,
        limit: Option<u32>,
    ) -> Result<Value, ServerReadError> {
        if matches!(session, "" | "." | "..") {
            return Err(ServerReadError::InvalidSessionId);
        }
        let cursor = cursor.map(Value::to_string);
        let limit = limit.map(|value| value.to_string());
        Self::json(self.get(
            token,
            &["mirror", "sessions", root.as_str(), session],
            [("cursor", cursor.as_deref()), ("limit", limit.as_deref())],
        )?)
        .await
    }

    pub async fn mirror_search(
        &self,
        token: &str,
        query: &str,
        limit: Option<u32>,
    ) -> Result<Value, ServerReadError> {
        let limit = limit.map(|value| value.to_string());
        Self::json(self.get(
            token,
            &["mirror", "search"],
            [("q", Some(query)), ("limit", limit.as_deref())],
        )?)
        .await
    }

    fn get<'a>(
        &self,
        token: &str,
        path: &[&str],
        query: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Result<RequestBuilder, ServerReadError> {
        if !valid_relay_bearer(token) {
            return Err(ServerReadError::InvalidToken);
        }
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .expect("validated HTTP(S) origin")
            .pop_if_empty()
            .extend(["api", "v1"])
            .extend(path.iter().copied());
        for (key, value) in query {
            if let Some(value) = value {
                url.query_pairs_mut().append_pair(key, value);
            }
        }
        Ok(self.http.get(url).bearer_auth(token))
    }

    async fn json<T: DeserializeOwned + Send + 'static>(
        request: RequestBuilder,
    ) -> Result<T, ServerReadError> {
        let response = request.send().await.map_err(http_error)?;
        if !response.status().is_success() {
            return Err(ServerReadError::Status(response.status()));
        }
        let body = response.bytes().await.map_err(http_error)?;
        Ok(tokio::task::spawn_blocking(move || serde_json::from_slice(&body)).await??)
    }
}

fn http_error(error: reqwest::Error) -> ServerReadError {
    ServerReadError::Http(error.without_url())
}
