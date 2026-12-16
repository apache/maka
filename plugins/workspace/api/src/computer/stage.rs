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

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerWatchStage")]
pub struct WatchStage {
    pub session_id: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(with = "StageSnapshot")]
pub struct ComputerStageSnapshot {
    #[serde(flatten)]
    pub stage: StageSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<StagePhase>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<StageMode>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum StagePhase {
    Idle,
    Live,
    Finished,
    Stopped,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum StageMode {
    Background,
    Browser,
    Drive,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerStageSnapshot", transform = stage_lifecycle)]
pub struct StageSnapshot {
    pub session_id: String,
    pub binding_id: Option<String>,
    pub revision: u64,
    pub targets: Vec<StageTarget>,
    pub active_target_id: Option<String>,
}

fn stage_lifecycle(schema: &mut schemars::Schema) {
    let mut generator = schemars::SchemaGenerator::default();
    let properties = schema.get_mut("properties").unwrap();
    properties["phase"] = Option::<StagePhase>::json_schema(&mut generator).into();
    properties["mode"] = Option::<StageMode>::json_schema(&mut generator).into();
}

#[derive(Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerStageTarget")]
pub struct StageTarget {
    pub id: String,
    pub revision: u64,
    pub title: String,
    pub kind: StageTargetKind,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "ComputerStageTargetKind")]
pub enum StageTargetKind {
    App,
    Browser,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerWatchFrames")]
pub struct WatchFrames {
    pub session_id: String,
    pub binding_id: String,
    #[schemars(length(min = 1, max = 5))]
    pub target_ids: Vec<String>,
    pub selected_target_id: Option<String>,
}

/// Notifications are small. Encoded images stay in one replaceable slot per
/// target, never in the ordered Host subscription queue or durable history.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerFrameNotice")]
pub struct FrameNotice {
    pub session_id: String,
    pub binding_id: String,
    pub feed_id: String,
    pub target_id: String,
    pub sequence: u64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerReadFrame")]
pub struct ReadFrame {
    pub session_id: String,
    pub binding_id: String,
    pub feed_id: String,
    pub target_id: String,
    pub after: u64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerPresentTarget")]
pub struct PresentTarget {
    pub session_id: String,
    pub binding_id: String,
    pub feed_id: String,
    pub target_id: String,
    pub revision: u64,
    pub area: PresentationArea,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerPresentationArea")]
pub struct PresentationArea {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "ComputerPresentationResult")]
pub enum PresentationResult {
    Presented { details: Value },
    Requested { details: Value },
    Partial { message: String, details: Value },
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "ComputerStageFrame")]
pub struct StageFrame {
    pub revision: u64,
    pub session_id: String,
    pub binding_id: String,
    pub target_id: String,
    pub sequence: u64,
    pub mime_type: String,
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "ComputerFrameResult")]
pub enum FrameResult {
    Frame { frame: StageFrame },
    Pending,
    Unavailable { message: String },
}

pub(super) fn method<I: JsonSchema, O: JsonSchema>(
    name: &str,
    mode: MethodMode,
) -> (String, Method) {
    (
        name.into(),
        Method {
            mode,
            input: schemars::schema_for!(I).into(),
            output: schemars::schema_for!(O).into(),
            progress: None,
            resources: BTreeMap::new(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_wire_accepts_existing_snapshots_and_optional_lifecycle() {
        let mut value = serde_json::json!({
            "sessionId":"s", "bindingId":"r", "revision":1, "targets":[], "activeTargetId":null
        });
        let snapshot: ComputerStageSnapshot = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(snapshot).unwrap(), value);
        value["mode"] = "drive".into();
        let Interface::Service { methods } = contract().interface else {
            unreachable!()
        };
        let schema = &methods["watchStage"].output;
        assert_eq!(schema["title"], "ComputerStageSnapshot");
        assert!(schema["properties"]["phase"].is_object());
        assert!(schema["properties"]["mode"].is_object());
        for phase in ["idle", "live", "finished", "stopped"] {
            value["phase"] = phase.into();
            let snapshot: ComputerStageSnapshot = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(snapshot).unwrap(), value);
        }
    }
}
