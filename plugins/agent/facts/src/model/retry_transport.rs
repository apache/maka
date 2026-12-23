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

use serde::{Deserialize, Serialize};

/// Replay budget phase, independent of disposable sockets and connection baselines.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RetryTransportPhase {
    #[default]
    Primary,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FallbackAvailability {
    Unavailable,
    /// A captured Primary route with no active lease; a reusable socket is not required.
    WarmIdlePrimary,
    /// A captured Primary route that can still fall back once Primary retries are
    /// exhausted (including `budget.retries == 0`), while deferring immediate
    /// transport-failure fallback so an isolated post-connect drop can reconnect on WS.
    DeferredImmediatePrimary,
}

impl FallbackAvailability {
    pub fn can_fallback(self) -> bool {
        matches!(self, Self::WarmIdlePrimary | Self::DeferredImmediatePrimary)
    }

    pub fn allows_immediate_fallback(self) -> bool {
        matches!(self, Self::WarmIdlePrimary)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelTransportEvidence {
    pub adapter: crate::composition::SourceRevision,
    pub route_identity: String,
    pub fallback: FallbackAvailability,
}
