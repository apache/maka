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
use uuid::Uuid;

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentAnnotationTarget")]
pub enum AnnotationTarget {
    History { position: HistoryRowAddress },
    Bot { sequence: u64 },
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentPassageAnnotation")]
pub struct PassageAnnotation {
    pub target: AnnotationTarget,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<u32>,
    pub quote: maka_agent_facts::input::QuoteRef,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAnnotationsRead")]
pub struct AnnotationsRead {
    pub session_id: String,
    pub after: Option<Uuid>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSavedAnnotation")]
pub struct SavedAnnotation {
    pub id: Uuid,
    pub revision: u64,
    pub annotation: PassageAnnotation,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAnnotationsPage")]
pub struct AnnotationsPage {
    pub entries: Vec<SavedAnnotation>,
    pub next_after: Option<Uuid>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAnnotationChange")]
pub struct AnnotationChange {
    pub session_id: String,
    pub id: Uuid,
    pub edit: AnnotationEdit,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentAnnotationEdit")]
pub enum AnnotationEdit {
    Save {
        expected_revision: Option<u64>,
        annotation: Box<PassageAnnotation>,
    },
    Delete {
        expected_revision: u64,
    },
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAnnotationResult")]
pub struct AnnotationResult {
    pub revision: u64,
}
