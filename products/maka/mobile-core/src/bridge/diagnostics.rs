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

use super::{Bridge, RemoteClientError, directory_failure};
use maka_remote_client::{DialStage, ServerReadError};
use serde_json::json;
use std::{
    hash::BuildHasher,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

// Only iOS registers the consumer. Unhandled events share the HostChannel inbox.
// Desktop unit tests install their own listener for the iOS bridge.
const ENABLED: bool = cfg!(any(
    target_os = "ios",
    all(test, not(target_os = "android"))
));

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

#[derive(Clone, Copy)]
pub(super) struct Trace {
    pub source: &'static str,
    pub alias: Option<u32>,
    pub route: Option<&'static str>,
}

impl Trace {
    pub fn anonymous(source: &'static str) -> Self {
        Self {
            source,
            alias: None,
            route: None,
        }
    }

    pub fn with_path(mut self, path: Option<maka_remote_client::PathSummary>) -> Self {
        self.route = path.map(|p| if p.direct { "direct" } else { "relay" });
        self
    }
}

fn completed_at() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock predates Unix epoch")
        .as_millis()
}

impl Bridge {
    pub(super) fn trace(&self, source: &'static str, root: &str) -> Trace {
        if !ENABLED {
            return Trace::anonymous(source);
        }
        // Random key per bridge lifetime: no durable identifier or reverse lookup table.
        let alias = (self.log_key.hash_one(root) & 0xff_ffff) as u32;
        Trace {
            source,
            alias: Some(alias),
            route: None,
        }
    }

    pub(super) async fn dial<T>(
        &self,
        trace: Trace,
        initial: DialStage,
        future: impl Future<Output = Result<T, RemoteClientError>>,
    ) -> Result<T, RemoteClientError> {
        if !ENABLED {
            return future.await;
        }
        let started = Instant::now();
        let (result, timings, direct) = initial.observe(future).await;
        let route = direct
            .map(|direct| if direct { "direct" } else { "relay" })
            .or(trace.route);
        let (stage, _) = timings.last().expect("dial includes its initial stage");
        self.emit(
            "ios.connectionDiagnostic",
            json!({
                "at": completed_at(), "source": trace.source, "alias": trace.alias, "route": route,
                "stage": stage, "ms": started.elapsed().as_millis(),
                "timings": timings, "outcome": result.as_ref().err().map_or("ok", category)
            }),
        );
        result
    }

    pub(super) fn record_step(
        &self,
        trace: Trace,
        stage: &'static str,
        started: Instant,
        outcome: &'static str,
    ) {
        if !ENABLED {
            return;
        }
        self.emit(
            "ios.connectionDiagnostic",
            json!({
                "at": completed_at(), "source": trace.source, "alias": trace.alias, "route": trace.route,
                "stage": stage, "ms": started.elapsed().as_millis(), "outcome": outcome
            }),
        );
    }

    pub(super) fn server_error(
        &self,
        stage: &'static str,
        started: Instant,
        cause: &ServerReadError,
    ) {
        let outcome = match cause {
            _ if cause.is_auth_rejected() => "accessDenied",
            ServerReadError::Http(e) if e.is_timeout() => "timedOut",
            ServerReadError::Http(_) | ServerReadError::Relay(_) => "transport",
            ServerReadError::Tls(_) => "tls",
            ServerReadError::Storage(_) => "storage",
            _ => "unknown",
        };
        self.record_step(Trace::anonymous("server"), stage, started, outcome);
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
