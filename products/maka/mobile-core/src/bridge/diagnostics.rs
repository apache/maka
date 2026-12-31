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
use maka_remote_client::{PathSummary, ServerReadError};
use serde_json::json;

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

static NEXT: AtomicU64 = AtomicU64::new(1);

impl Trace {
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
            attempt: None,
        }
    }

    pub(super) fn checkpoint(
        &self,
        mut trace: Trace,
        stage: &'static str,
        started: Instant,
    ) -> Trace {
        if let Some(logs) = &self.logs
            && trace.epoch != 0
        {
            trace.attempt = Some(NEXT.fetch_add(1, Ordering::Relaxed));
            logs.push(trace.epoch, trace.event(stage, started, "observed"));
        }
        trace
    }

    pub(super) async fn dial<T>(
        &self,
        trace: &Trace,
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
        let attempt = NEXT.fetch_add(1, Ordering::Relaxed);
        let started = Instant::now();
        let checkpoint = trace.clone();
        let writer = logs.clone();
        let (result, timings, path) = initial
            .observe_with(future, move |stage, path| {
                if writer.epoch() != checkpoint.epoch {
                    return;
                }
                let mut row = checkpoint.event(stage, started, "observed");
                if let Some(p) = path {
                    row["route"] = json!(if p.direct { "direct" } else { "relay" });
                    row["address"] = json!(p.remote_authority());
                }
                row["attempt"] = json!(attempt);
                writer.push(checkpoint.epoch, row);
            })
            .await;
        let (stage, _) = timings.last().expect("dial includes its initial stage");
        let mut row = trace.clone().with_path(path).event(
            stage,
            started,
            result.as_ref().err().map_or("ok", category),
        );
        if let Err(RemoteClientError::Io(e)) = &result {
            row["code"] = json!(e.raw_os_error())
        }
        row["timings"] = json!(timings);
        row["attempt"] = json!(attempt);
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
                trace.route = route(&active.info);
                if let Ok(calls) = self.fleet.remote_calls(&root) {
                    trace = trace.with_path(calls.path_summary());
                }
            }
            trace.name = state
                .directory_host(key)
                .map(|h| h.display_name.clone())
                .or_else(|| state.profiles.get(key).map(|p| p.host_name().to_owned()));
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
