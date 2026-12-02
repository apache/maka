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

use crate::durable::UnixMillis;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct TopicId(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DossierSignal {
    Red,
    Yellow,
    Green,
    Done,
}

impl DossierSignal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Done => "done",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DossierArtifact {
    pub path: String,
    pub purpose: String,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DossierRecord {
    pub topic_id: TopicId,
    pub title: String,
    pub signal: DossierSignal,
    pub priority_weight: f64,
    pub window_at: Option<UnixMillis>,
    pub revision: u64,
    pub summary_md: String,
    pub artifacts: Vec<DossierArtifact>,
    pub linked_task_ids: Vec<String>,
    pub thread_session_id: Option<String>,
    pub muted: bool,
    pub last_checked_at: UnixMillis,
    pub last_material_change_at: UnixMillis,
    pub last_notified_revision: u64,
    pub last_interrupt_reason: Option<String>,
    pub last_interrupt_at: Option<UnixMillis>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DossierSummary {
    pub topic_id: TopicId,
    pub title: String,
    pub signal: DossierSignal,
    pub window_at: Option<UnixMillis>,
    pub revision: u64,
    pub last_material_change_at: UnixMillis,
    pub muted: bool,
    pub artifact_count: u64,
    pub last_notified_revision: u64,
    pub last_interrupt_reason: Option<String>,
    pub last_interrupt_at: Option<UnixMillis>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiscoveryInterrupt {
    pub topic_id: TopicId,
    pub revision: u64,
    pub reason: String,
    pub at: UnixMillis,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DossierChoice {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub resolves: bool,
    pub instruction: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DossierRevision {
    pub revision: u64,
    pub at: UnixMillis,
    pub title: String,
    pub signal: DossierSignal,
    pub summary_md: String,
    #[serde(default)]
    pub change_note: Option<String>,
    #[serde(default)]
    pub artifacts: Vec<DossierArtifact>,
    #[serde(default)]
    pub choices: Vec<DossierChoice>,
    #[serde(default)]
    pub chosen_key: Option<String>,
    pub chosen_at: Option<UnixMillis>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DossierDetail {
    #[serde(flatten)]
    pub dossier: DossierRecord,
    #[serde(default)]
    pub revisions: Vec<DossierRevision>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Dossiers {
    pub dossiers: Vec<DossierSummary>,
    pub notifications_enabled: bool,
}
