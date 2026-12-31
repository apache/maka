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

use super::*;
use maka_remote_client::{MakaServerReadClient, RelayEndpoint, ServerDirectory};
use maka_remote_client::{PathSummary, ServerReadError};
use serde_json::json;
use std::error::Error;

fn error_chain(mut cause: &(dyn Error + 'static)) -> Vec<String> {
    // Peer close reasons, request URLs and custom io::Error messages can carry credentials.
    let mut chain = vec![];
    for _ in 0..12 {
        let label = if let Some(e) = cause.downcast_ref::<std::io::Error>() {
            chain.push(format!("io::{:?}", e.kind()));
            if let Some(code) = e.raw_os_error() {
                chain.push(std::io::Error::from_raw_os_error(code).to_string());
            }
            if let Some(inner) = e.get_ref() {
                cause = inner;
                continue;
            }
            break;
        } else if let Some(e) = cause.downcast_ref::<RemoteClientError>() {
            match e {
                RemoteClientError::HostHandshakeFailed(_) => "Host handshake",
                RemoteClientError::Transport(_) => "transport",
                RemoteClientError::Io(_) => "transport IO",
                RemoteClientError::RootIdMismatch { .. } => "Host advertised a different root",
                RemoteClientError::PeerAccessRevoked => "peer access revoked",
                RemoteClientError::LocalAccessBlocked => "local access blocked",
                RemoteClientError::RelayAuth(_) => "relay authentication rejected",
                RemoteClientError::HostRejected(_) => "Host rejected request",
                _ => category(e),
            }
            .to_owned()
        } else if let Some(e) = cause.downcast_ref::<ServerReadError>() {
            if let ServerReadError::Http(http) = e {
                chain.push(format!(
                    "HTTP connect={} timeout={} status={:?}",
                    http.is_connect(),
                    http.is_timeout(),
                    http.status()
                ));
            }
            e.to_string()
        } else if cause.is::<tokio::time::error::Elapsed>() {
            "deadline elapsed".to_owned()
        } else if let Some(e) = cause.downcast_ref::<WsError>() {
            match e {
                WsError::ConnectionClosed => "WebSocket closed",
                WsError::AlreadyClosed => "WebSocket already closed",
                WsError::Protocol(_) => "WebSocket protocol error",
                _ => "WebSocket error",
            }
            .to_owned()
        } else {
            maka_remote_client::transport_diagnostic(cause)
                .unwrap_or("unclassified cause")
                .to_owned()
        };
        chain.push(label);
        let Some(next) = cause.source() else { break };
        cause = next;
    }
    chain
}

pub(super) fn category(cause: &RemoteClientError) -> &'static str {
    match cause {
        RemoteClientError::HostHandshakeFailed(inner) => category(inner),
        RemoteClientError::Transport(_) => "transport",
        RemoteClientError::Pairing(_) => "pairing",
        RemoteClientError::Protocol(_) | RemoteClientError::RootIdMismatch { .. } => "protocol",
        RemoteClientError::Io(e) if e.kind() != std::io::ErrorKind::TimedOut => "io",
        _ => directory_failure(cause).code(),
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Trace {
    pub source: &'static str,
    pub root: Option<String>,
    pub name: Option<String>,
    pub route: Option<&'static str>,
    pub address: Option<String>,
    pub code: Option<i32>,
    pub attempt: Option<u64>,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub context: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_chain: Option<Vec<String>>,
    #[serde(skip)]
    pub epoch: u64,
}

fn authority(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "https" | "http" | "ws" | "wss") {
        return None;
    }
    Some(format!("{}:{}", url.host()?, url.port_or_known_default()?))
}

static NEXT: std::sync::LazyLock<AtomicU64> = std::sync::LazyLock::new(|| {
    AtomicU64::new((uuid::Uuid::new_v4().as_u128() as u64) & ((1 << 52) - 1))
});

impl Trace {
    pub fn candidates(mut self, relays: &[RelayEndpoint], direct: &[String]) -> Self {
        if self.epoch != 0 {
            self.context["relayCandidates"] = json!(
                relays
                    .iter()
                    .map(|r| json!({"address":authority(&r.url),"quicPort":r.quic_port}))
                    .collect::<Vec<_>>()
            );
            self.context["savedDirect"] = json!(
                direct
                    .iter()
                    .filter_map(|s| s
                        .parse::<std::net::SocketAddr>()
                        .map(|a| a.to_string())
                        .ok()
                        .or_else(|| authority(s)))
                    .collect::<Vec<_>>()
            );
        }
        self
    }

    pub fn failure(&mut self, cause: &(dyn Error + 'static)) {
        if self.epoch != 0 {
            self.error_chain = Some(error_chain(cause));
        }
    }

    pub fn named(mut self, name: &str) -> Self {
        if self.epoch != 0 {
            self.name = Some(name.to_owned())
        }
        self
    }

    pub fn endpoint(mut self, endpoint: &str) -> Self {
        if self.epoch != 0 {
            self.address = authority(endpoint)
        }
        self
    }

    pub fn update_path(&mut self, path: PathSummary) -> Option<Self> {
        let route = Some(if path.direct { "direct" } else { "relay" });
        let address = path.remote_authority();
        if self.route == route && self.address == address {
            return None;
        }
        let previous_route = std::mem::replace(&mut self.route, route);
        let previous_address = std::mem::replace(&mut self.address, address);
        let mut change = self.clone();
        change.context["fromRoute"] = json!(previous_route);
        change.context["fromAddress"] = json!(previous_address);
        Some(change)
    }

    pub fn with_path(mut self, path: Option<PathSummary>) -> Self {
        if self.epoch != 0
            && let Some(p) = path
        {
            self.route = Some(if p.direct { "direct" } else { "relay" });
            self.address = p.remote_authority();
        }
        self
    }

    fn event(&self, stage: impl Serialize, started: Instant, outcome: &str) -> Value {
        let mut row = json!(self);
        row["stage"] = json!(stage);
        row["outcome"] = json!(outcome);
        row["ms"] = json!(started.elapsed().as_millis());
        row
    }
}

impl Bridge {
    pub(super) fn trace(&self, source: &'static str, root: &str) -> Trace {
        let epoch = self.logs.as_ref().map_or(0, log_store::Recorder::epoch);
        Trace {
            source,
            epoch,
            root: (epoch != 0 && !root.is_empty()).then(|| root.to_owned()),
            name: None,
            route: None,
            address: None,
            code: None,
            attempt: (epoch != 0).then(|| NEXT.fetch_add(1, Ordering::Relaxed)),
            context: Value::Null,
            error_chain: None,
        }
    }

    pub(super) fn checkpoint(&self, trace: Trace, stage: &'static str, started: Instant) -> Trace {
        if let Some(logs) = &self.logs
            && trace.epoch != 0
        {
            logs.push(trace.epoch, trace.event(stage, started, "observed"));
        }
        trace
    }

    pub(super) async fn dial<T>(
        &self,
        trace: &mut Trace,
        initial: DialStage,
        future: impl Future<Output = Result<T, RemoteClientError>>,
    ) -> Result<T, RemoteClientError> {
        let Some(logs) = self
            .logs
            .as_ref()
            .filter(|l| trace.epoch != 0 && l.epoch() == trace.epoch)
        else {
            return future.await;
        };

        let started = Instant::now();
        let mut checkpoint = trace.clone();
        if trace.root.is_some() && matches!(trace.source, "server" | "serverManual") {
            checkpoint.context["serverDialTotalMs"] =
                json!(ServerDirectory::DIAL_TIMEOUT.as_millis());
        }
        if trace.source != "websocket" {
            checkpoint.context["quicOpenBiMs"] =
                json!(maka_remote_client::OPEN_BI_TIMEOUT.as_millis());
        }
        let mut final_trace = checkpoint.clone();
        let writer = logs.clone();
        let (result, timings, path) = initial
            .observe_network(future, move |stage, path, endpoint| {
                if writer.epoch() != checkpoint.epoch {
                    return;
                }
                let mut row = checkpoint.event(stage, started, "observed");
                if let Some(p) = path {
                    row["route"] = json!(if p.direct { "direct" } else { "relay" });
                    row["address"] = json!(p.remote_authority());
                }
                if let Some(endpoint) = endpoint {
                    row["iroh"] = endpoint.diagnostic_addresses();
                }
                row["dial"] = json!(true);
                writer.push(checkpoint.epoch, row);
            })
            .await;
        let (stage, duration) = timings.last().expect("dial includes its initial stage");
        final_trace = final_trace.with_path(path);
        trace.route = final_trace.route;
        trace.address.clone_from(&final_trace.address);
        if let Err(cause) = &result {
            final_trace.failure(cause);
        }
        let mut row =
            final_trace.event(stage, started, result.as_ref().err().map_or("ok", category));
        if let Err(RemoteClientError::Io(e)) = &result {
            row["code"] = json!(e.raw_os_error())
        }
        row["timings"] = json!(timings);
        row["dial"] = json!(true);
        row["stageMs"] = json!(duration);
        let total = row["context"]["serverDialTotalMs"]
            .as_u64()
            .or_else(|| row["context"]["backgroundRemainingMs"].as_u64());
        let mut elapsed = 0;
        for (phase, ms) in &timings {
            let phase_limit = if *phase == DialStage::Channel {
                row["context"]["quicOpenBiMs"].as_u64()
            } else {
                None
            };
            let phase_name = json!(phase);
            row["budgets"][phase_name.as_str().unwrap()] = json!({
                "ownMs": phase_limit,
                "sharedRemainingAtEntryMs": total.map(|limit| limit.saturating_sub(elapsed)),
            });
            elapsed += *ms as u64;
        }
        logs.push(trace.epoch, row);
        result
    }

    pub(super) fn record_step(
        &self,
        trace: Trace,
        stage: &'static str,
        started: Instant,
        outcome: &'static str,
    ) {
        if let Some(logs) = &self.logs
            && trace.epoch != 0
        {
            logs.push(trace.epoch, trace.event(stage, started, outcome));
        }
    }

    pub(super) fn server_error(
        &self,
        mut trace: Trace,
        stage: &'static str,
        started: Instant,
        cause: &ServerReadError,
    ) {
        trace.failure(cause);
        trace.code = match cause {
            ServerReadError::Status(s) => Some(i32::from(s.as_u16())),
            ServerReadError::Http(e) => e.status().map(|s| i32::from(s.as_u16())),
            ServerReadError::Storage(e) => e.raw_os_error(),
            _ => None,
        };
        let outcome = match cause {
            _ if cause.is_auth_rejected() => "accessDenied",
            ServerReadError::Http(e) if e.is_timeout() => "timedOut",
            ServerReadError::Http(_) | ServerReadError::Relay(_) => "transport",
            ServerReadError::Tls(_) => "tls",
            ServerReadError::Storage(_) => "storage",
            _ => "unknown",
        };
        self.record_step(trace, stage, started, outcome);
    }
}

pub(super) fn route(info: &serde_json::Value) -> Option<&'static str> {
    if info["transport"] == "websocket" {
        return Some("websocket");
    }
    match info["pathSummary"]["kind"].as_str() {
        Some("direct") => Some("direct"),
        Some("relay") => Some("relay"),
        _ => None,
    }
}

impl Bridge {
    pub(super) fn directory_part(
        origin: &str,
        relay: bool,
        stage: &str,
        elapsed: Duration,
        cause: Option<&ServerReadError>,
    ) -> Value {
        json!({"stage":stage,"origin":authority(origin),"viaRelay":relay,
            "ms":elapsed.as_millis(),"requestBudgetMs":MakaServerReadClient::REQUEST_TIMEOUT.as_millis(),
            "httpConnectBudgetMs":(!relay).then(||MakaServerReadClient::CONNECT_TIMEOUT.as_millis()),
            "errorChain":cause.map(|e| error_chain(e))})
    }

    pub(super) fn server_trace(&self, server: &ServerConnection) -> Trace {
        let trace = self.trace("server", "");
        if trace.epoch == 0 {
            return trace;
        }
        trace.endpoint(&server.server_url())
    }

    pub(super) async fn diagnostic_request(&self, data: Value) -> Result<Value, String> {
        let logs = self.logs.as_ref().ok_or("Diagnostics unavailable")?;
        if data["kind"] != "record" {
            return logs.request(data).await;
        }
        // JS can report only these four measurements. Resolve names and paths
        // locally, never pass an untyped payload to the writer.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Measurement {
            stage: String,
            outcome: String,
            root: Option<RootId>,
            ms: u64,
            epoch: u64,
            generation: Option<u64>,
        }
        let m: Measurement = decode(data["step"].clone())?;
        if m.epoch == 0 || logs.epoch() != m.epoch {
            return Ok(Value::Null);
        }
        let source = match (m.stage.as_str(), m.outcome.as_str()) {
            ("camera", "accessDenied" | "failed") | ("qr", "ok" | "invalid")
                if m.root.is_none() =>
            {
                "scan"
            }
            ("probe", "ok" | "failed") if m.root.is_some() => "host",
            ("firstWatchDelivery", "ok" | "failed") if m.root.is_some() => "catalog",
            _ => return Err("Invalid diagnostic measurement".into()),
        };
        let mut trace = self.trace(source, "");
        if let Some(root) = m.root {
            let state = self.state.lock().await;
            let key = root.as_str();
            if let Some(active) = state.connections.get(key) {
                if m.generation.is_some_and(|id| id != active.id) {
                    return Ok(Value::Null);
                }
                if active.trace.epoch == m.epoch {
                    trace = active.trace.clone();
                    trace.context["connectionSource"] = json!(trace.source);
                    trace.source = source;
                }
                trace.route = route(&active.info).or(trace.route);
                if let Ok(calls) = self.fleet.remote_calls(&root) {
                    trace = trace.with_path(calls.path_summary());
                }
            } else if m.generation.is_some() {
                return Ok(Value::Null);
            }
            trace.name = state
                .directory_host(key)
                .map(|h| h.display_name.clone())
                .or_else(|| state.profiles.get(key).map(|p| p.host_name().to_owned()))
                .or(trace.name);
            trace.root = Some(root.to_string());
        }
        let mut event = json!(trace);
        event["stage"] = json!(m.stage);
        event["ms"] = json!(m.ms);
        event["outcome"] = json!(m.outcome);
        logs.push(m.epoch, event);
        Ok(Value::Null)
    }
}

#[test]
fn diagnostics_only_read_network_authority() {
    assert_eq!(
        authority("wss://user:secret@example.org:8844/bearer?token=private#fragment").as_deref(),
        Some("example.org:8844")
    );
    assert_eq!(
        authority("https://[2001:db8::1]/").as_deref(),
        Some("[2001:db8::1]:443")
    );
    assert_eq!(authority("maka://server/secret"), None);
}
