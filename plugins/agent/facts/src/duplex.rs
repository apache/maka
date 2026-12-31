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
    pub pinned: String,
    pub digest: String,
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

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
/// Complete confirms continuous playback of the identified unit or stopped transcript.
/// OpenAI uses session-relative milliseconds. FC and Gemini use local playback offsets.
pub struct Playout {
    pub output: Output,
    pub transcript_id: Option<String>,
    pub from_ms: u64,
    pub through_ms: u64,
    pub state: Playback,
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
}
