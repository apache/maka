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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bootstrap {
    /// Seamless continuation framing when rebuilding an in-progress call (empty on initial open).
    pub framing: String,
    /// Pinned memory, active stage pointer, open choices, and active/blocked workers.
    pub pinned: String,
    /// Explicitly completed actions/tool receipts in this call ("ALREADY COMPLETED").
    pub receipts: Vec<String>,
    /// Pre-warmed digest covering only history strictly older than `recent`.
    pub digest: String,
    /// Verbatim sliding tail of the latest turns (never compressed into `digest`).
    pub recent: Vec<String>,
}

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Output {
    Fc { generation: u64, unit: u64 },
    Stream(String),
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Progress,
    Complete,
    Interrupted,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FcTurnState {
    Speaking,
    TurnEnded,
    Listening,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
/// Complete confirms continuous playback of the identified unit or stopped transcript.
/// OpenAI uses session-relative milliseconds. FC and Gemini use local playback offsets.
pub struct Playout {
    pub output: Output,
    pub transcript_id: Option<String>,
    pub from_ms: u64,
    pub through_ms: u64,
    pub state: Playback,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aligned_prefix: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RealtimeProtocol {
    OpenaiLive,
    OpenaiRealtime,
    GeminiLive,
    Minicpm,
}

impl RealtimeProtocol {
    pub fn id(self) -> &'static str {
        match self {
            Self::OpenaiLive => "openai_live",
            Self::OpenaiRealtime => "openai_realtime",
            Self::GeminiLive => "gemini_live",
            Self::Minicpm => "minicpm",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::OpenaiLive => "gpt-live-1.2",
            Self::OpenaiRealtime => "gpt-realtime",
            Self::GeminiLive => "gemini-live-duplex-1",
            Self::Minicpm => "MiniCPM-o-5.5",
        }
    }

    pub const fn emits_user_transcript(self) -> bool {
        match self {
            Self::OpenaiLive | Self::OpenaiRealtime | Self::GeminiLive => true,
            Self::Minicpm => false,
        }
    }
}

fn websocket_scheme(scheme: &str, allow_ws: bool) -> Result<&'static str, String> {
    match scheme {
        "http" => Ok("ws"),
        "https" => Ok("wss"),
        "ws" if allow_ws => Ok("ws"),
        "wss" if allow_ws => Ok("wss"),
        _ if allow_ws => Err("Expected an HTTP, HTTPS, WS, or WSS realtime endpoint".into()),
        _ => Err("Expected an HTTP or HTTPS connection".into()),
    }
}

/// Resolves the exact WebSocket URL for a realtime call from the connection base URL,
/// protocol, model, screen flag, and optional user endpoint override.
/// Shared by backend dialing and UI preview so displayed and dialed URLs cannot diverge.
pub fn resolve_realtime_endpoint(
    base: &str,
    protocol: RealtimeProtocol,
    model: &str,
    screen: bool,
    endpoint_override: Option<&str>,
) -> Result<String, String> {
    use RealtimeProtocol::*;

    let override_value = endpoint_override.map(str::trim).filter(|s| !s.is_empty());
    let (mut url, from_override) = match override_value {
        Some(ov) if ov.starts_with("//") => {
            return Err("Expected a relative path or full HTTP(S)/WS(S) realtime endpoint".into());
        }
        Some(ov) if ov.contains("://") => {
            let mut parsed = url::Url::parse(ov).map_err(|e| e.to_string())?;
            let scheme = websocket_scheme(parsed.scheme(), true)?;
            parsed
                .set_scheme(scheme)
                .map_err(|_| "Invalid realtime URL scheme")?;
            if parsed.host_str().is_none() {
                return Err("Invalid realtime endpoint URL".into());
            }
            (parsed, true)
        }
        Some(ov) => {
            let mut parsed = url::Url::parse(base.trim()).map_err(|e| e.to_string())?;
            let scheme = websocket_scheme(parsed.scheme(), false)?;
            parsed
                .set_scheme(scheme)
                .map_err(|_| "Invalid realtime URL scheme")?;
            let base_origin = parsed.origin();
            let base_query: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let relative = if ov.starts_with('/') || ov.starts_with('?') {
                ov.to_owned()
            } else {
                format!("/{ov}")
            };
            let mut joined = parsed.join(&relative).map_err(|e| e.to_string())?;
            if joined.origin() != base_origin {
                return Err("Realtime endpoint path must stay on the connection host".into());
            }
            if !base_query.is_empty() {
                let override_query: Vec<(String, String)> = joined
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                let mut merged: Vec<(String, String)> = {
                    let override_keys: std::collections::HashSet<&str> =
                        override_query.iter().map(|(k, _)| k.as_str()).collect();
                    base_query
                        .into_iter()
                        .filter(|(k, _)| !override_keys.contains(k.as_str()))
                        .collect()
                };
                merged.extend(override_query);
                joined.set_query(None);
                if !merged.is_empty() {
                    joined.query_pairs_mut().extend_pairs(merged);
                }
            }
            (joined, true)
        }
        None => {
            let mut parsed = url::Url::parse(base.trim()).map_err(|e| e.to_string())?;
            let scheme = websocket_scheme(parsed.scheme(), false)?;
            parsed
                .set_scheme(scheme)
                .map_err(|_| "Invalid realtime URL scheme")?;
            (parsed, false)
        }
    };

    if !from_override {
        let path = url.path().trim_end_matches('/').to_owned();
        match protocol {
            OpenaiLive => {
                if !path.ends_with("/live/sessions") {
                    url.set_path(&format!("{path}/live/sessions"));
                }
            }
            OpenaiRealtime => {
                if !path.ends_with("/realtime") {
                    url.set_path(&format!("{path}/realtime"));
                }
            }
            GeminiLive => {
                if !path.ends_with("/interactions/live") {
                    url.set_path(&format!("{path}/interactions/live"));
                }
            }
            Minicpm if path.ends_with("/v1") => {
                url.set_path(&format!("{path}/realtime"));
            }
            Minicpm if path.is_empty() => {
                url.set_path("/backend");
            }
            Minicpm => {}
        }
    }

    let final_path = url.path().trim_end_matches('/');
    let effective_model = {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            protocol.default_model()
        } else {
            trimmed
        }
    };
    let needs_model_query = match protocol {
        OpenaiRealtime => true,
        Minicpm => final_path.ends_with("/v1/realtime"),
        OpenaiLive | GeminiLive => false,
    };
    if needs_model_query {
        if !url.query_pairs().any(|(k, _)| k == "model") {
            url.query_pairs_mut().append_pair("model", effective_model);
        }
        if protocol == Minicpm && !url.query_pairs().any(|(k, _)| k == "mode") {
            url.query_pairs_mut()
                .append_pair("mode", if screen { "omni" } else { "audio" });
        }
    }

    Ok(url.into())
}
