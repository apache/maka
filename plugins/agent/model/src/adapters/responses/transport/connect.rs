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

use super::error;
use maka_agent_ports::model::Connect;
use maka_agent_ports::model::Socket;
use maka_agent_ports::model::Transport;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::sync::Arc;
use std::{collections::BTreeMap, time::Duration};

pub(super) enum ConnectError {
    /// Endpoint rejected the WebSocket upgrade at the protocol level (e.g. HTTP 400/404/426).
    Unsupported(String),
    /// Handshake failed due to a transient network/upstream interruption.
    Transient(String),
    Fatal(super::super::Error),
}

fn is_upgrade_unsupported(cause: &maka_agent_ports::model::Error) -> bool {
    match cause {
        maka_agent_ports::model::Error::Http { status, .. } => {
            !matches!(*status, 408 | 429 | 500 | 502 | 503 | 504)
        }
        maka_agent_ports::model::Error::Adapter(message) => {
            message.contains("invalid WebSocket upgrade")
        }
        _ => false,
    }
}

pub(super) async fn open(
    network: &dyn Transport,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> std::result::Result<Arc<dyn Socket>, ConnectError> {
    let mut request_headers = HeaderMap::new();
    for (name, value) in headers {
        if matches!(
            name.as_str(),
            "host" | "connection" | "upgrade" | "content-length"
        ) {
            continue;
        }
        let name: HeaderName = name
            .parse()
            .map_err(|_| ConnectError::Fatal(error("invalid Responses WebSocket header")))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| ConnectError::Fatal(error("invalid Responses WebSocket header")))?;
        request_headers.try_insert(name, value).map_err(|_| {
            ConnectError::Fatal(error("Responses WebSocket headers cannot be represented"))
        })?;
    }
    if !request_headers.contains_key("openai-beta") {
        request_headers
            .try_insert(
                "openai-beta",
                HeaderValue::from_static("responses_websockets=2026-02-06"),
            )
            .map_err(|_| {
                ConnectError::Fatal(error("Responses WebSocket headers cannot be represented"))
            })?;
    }
    // One initial attempt, then five exponential retries for transient handshake
    // errors. Protocol upgrade rejections fail fast without burning retry sleeps.
    // No response.create has been sent yet, so reconnecting cannot replay it.
    let mut last_failure = None;
    for attempt in 0..=5 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(100 << (attempt - 1))).await;
        }
        match tokio::time::timeout(
            Duration::from_secs(15),
            network.connect(Connect {
                url: url.into(),
                headers: request_headers
                    .iter()
                    .map(|(name, value)| {
                        (
                            name.to_string(),
                            value
                                .as_bytes()
                                .iter()
                                .map(|byte| char::from(*byte))
                                .collect(),
                        )
                    })
                    .collect(),
            }),
        )
        .await
        {
            Ok(Ok(socket)) => return Ok(socket),
            Ok(Err(maka_agent_ports::model::Error::LocalAuthorization(cause))) => {
                return Err(ConnectError::Fatal(
                    super::super::Error::LocalAuthorization(cause),
                ));
            }
            Ok(Err(maka_agent_ports::model::Error::Cancelled)) => {
                return Err(ConnectError::Fatal(super::super::Error::Cancelled));
            }
            Ok(Err(maka_agent_ports::model::Error::CleanupUnconfirmed)) => {
                return Err(ConnectError::Fatal(super::super::Error::CleanupUnconfirmed));
            }
            Ok(Err(cause)) if is_upgrade_unsupported(&cause) => {
                return Err(ConnectError::Unsupported(format!(
                    "Responses WebSocket upgrade rejected before dispatch: {cause}"
                )));
            }
            Ok(Err(cause)) => last_failure = Some(cause.to_string()),
            Err(cause) => last_failure = Some(cause.to_string()),
        }
    }
    Err(ConnectError::Transient(format!(
        "Responses WebSocket handshake failed before dispatch: {}",
        last_failure.expect("six handshake attempts supplied their failure")
    )))
}
