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

use crate::durable::FactId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use uuid::Uuid;

pub fn operation_uuid(execution: &crate::durable::ExecutionIdentity, operation_id: &str) -> Uuid {
    let bytes = serde_json::to_vec(&(execution, operation_id)).expect("Host tool identity");
    let digest = Sha256::digest(bytes);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    // A deterministic nonnil UUID in the native Agent's actual caller namespace.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}
pub fn call_fact_id(kind: &str, operation_id: &str) -> FactId {
    FactId::try_from(Uuid::from_bytes(
        Sha256::digest(format!("{kind}:{operation_id}"))[..16]
            .try_into()
            .expect("digest prefix"),
    ))
    .expect("operation identity")
}

/// Stable Host tool-use identity shared by client callbacks and presentation.
/// Provider IDs remain step-scoped model evidence and may not be wire-safe.
pub fn tool_use_id(run_id: crate::durable::RunId, operation_id: &str) -> String {
    let bytes = serde_json::to_vec(&("maka.tool-presentation.v2", run_id, operation_id)).unwrap();
    format!("tool_{}", hex::encode(Sha256::digest(bytes)))
}

pub fn provider_result_id(event_id: &str, part_index: usize) -> String {
    format!("{event_id}_tool_result_{part_index}")
}

pub fn metered_usage_id(event_id: &str) -> String {
    format!("{event_id}:usage")
}

pub fn parse_metered_usage_id(id: &str) -> Option<&str> {
    id.strip_suffix(":usage")
}

pub fn parse_provider_result_id(id: &str) -> Option<(&str, usize)> {
    let (event, index) = id.rsplit_once("_tool_result_")?;
    let index: usize = index.parse().ok()?;
    (provider_result_id(event, index) == id).then_some((event, index))
}

/// Recorded Host settlement for presentation; returned is not business success.
/// Foreign/provider results do not establish this Host evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolSettlement {
    Returned,
    Failed,
    Unknown,
    Rejected,
}

/// Refusal category without input-derived explanation text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RejectionKind {
    Superseded,
    Unavailable,
    InvalidInput,
    PolicyDenied,
    PreparationFailed,
    ExclusiveConflict,
    Cancelled,
}

/// An explicit refusal before effect admission, not an inference from a missing T1.
#[derive(
    Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error, schemars::JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolRejection {
    #[error("not executed: superseded by new user input")]
    Superseded,
    #[error("tool is unavailable")]
    Unavailable,
    #[error("invalid tool input: {message}")]
    InvalidInput { message: String },
    #[error("tool policy denied: {message}")]
    PolicyDenied { message: String },
    #[error("tool preparation failed: {message}")]
    PreparationFailed { message: String },
    #[error("tool conflicts with exclusive step execution")]
    ExclusiveConflict,
    #[error("tool cancelled before dispatch; tool was not executed")]
    Cancelled,
}

impl ToolRejection {
    pub fn kind(&self) -> RejectionKind {
        match self {
            Self::Superseded => RejectionKind::Superseded,
            Self::Unavailable => RejectionKind::Unavailable,
            Self::InvalidInput { .. } => RejectionKind::InvalidInput,
            Self::PolicyDenied { .. } => RejectionKind::PolicyDenied,
            Self::PreparationFailed { .. } => RejectionKind::PreparationFailed,
            Self::ExclusiveConflict => RejectionKind::ExclusiveConflict,
            Self::Cancelled => RejectionKind::Cancelled,
        }
    }

    /// The result of a tool whose approval was refused or closed without an answer.
    /// An approval that nobody answered in time counts as denied.
    pub fn for_refused_approval(outcome: &crate::interaction::InteractionOutcome) -> Self {
        use crate::interaction::{ClosureReason, InteractionOutcome};
        match outcome {
            InteractionOutcome::Closure {
                reason: ClosureReason::Steered,
                ..
            } => Self::Superseded,
            InteractionOutcome::Closure {
                reason: ClosureReason::TimedOut,
                ..
            } => Self::PolicyDenied {
                message: ClosureReason::TIMED_OUT_MESSAGE.into(),
            },
            InteractionOutcome::Closure { .. } => Self::Cancelled,
            _ => Self::PolicyDenied {
                message: "The original tool approval was refused".into(),
            },
        }
    }
}

/// A Tool Call is distinct from its durable host operation. Origin determines
/// model visibility; it is not an independent flag that can contradict ancestry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ToolCallIdentity {
    pub tool_call_id: String,
    pub origin: ToolOrigin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolOrigin {
    Provider {
        link: crate::durable::AgentStepLink,
    },
    CodeMode {
        cell: crate::cells::CellId,
        owner: crate::cells::CellOwner,
        parent_operation_id: String,
        parent_tool_call_id: String,
    },
    /// An independently running cell accepted by an exec control call.
    /// Its parent may settle once startup/observation completes; its own nested
    /// tool effects must still drain before the cell's canonical settlement.
    CodeCell {
        cell: crate::cells::CellId,
        owner: crate::cells::CellOwner,
        parent_operation_id: String,
        parent_tool_call_id: String,
    },
    Standalone,
    /// An actual Host SDK child of the original external task, not provider output.
    External {
        task: crate::durable::ExternalTaskId,
        operation: uuid::Uuid,
        package_id: String,
        entry_id: String,
        activation: String,
    },
    /// Explicit Host SDK work, never dispatch inferred from executor observations.
    HostSdk {
        package_id: String,
        entry_id: String,
        activation: String,
        parent: Option<HostSdkParent>,
    },
}

// Nested effects retain their original canonical encoding. Only an observer
// adds relationship evidence; existing journal bytes and proofs stay intact.
#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "ToolOrigin")]
enum WireToolOrigin<'a> {
    Provider {
        link: crate::durable::AgentStepLink,
    },
    CodeMode {
        cell: crate::cells::CellId,
        owner: crate::cells::CellOwner,
        parent_operation_id: Cow<'a, str>,
        parent_tool_call_id: Cow<'a, str>,
    },
    CodeCell {
        cell: crate::cells::CellId,
        owner: crate::cells::CellOwner,
        parent_operation_id: Cow<'a, str>,
        parent_tool_call_id: Cow<'a, str>,
    },
    Standalone,
    External {
        task: crate::durable::ExternalTaskId,
        operation: uuid::Uuid,
        package_id: Cow<'a, str>,
        entry_id: Cow<'a, str>,
        activation: Cow<'a, str>,
    },
    HostSdk {
        package_id: Cow<'a, str>,
        entry_id: Cow<'a, str>,
        activation: Cow<'a, str>,
        parent_operation_id: Option<Cow<'a, str>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_relationship: Option<HostSdkRelationship<'a>>,
    },
}

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum HostSdkRelationship<'a> {
    EvaluationObserver { epoch: Cow<'a, str> },
}

impl Serialize for ToolOrigin {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let origin = match self {
            Self::Provider { link } => WireToolOrigin::Provider { link: *link },
            Self::CodeMode {
                cell,
                owner,
                parent_operation_id,
                parent_tool_call_id,
            } => WireToolOrigin::CodeMode {
                cell: *cell,
                owner: owner.clone(),
                parent_operation_id: Cow::Borrowed(parent_operation_id),
                parent_tool_call_id: Cow::Borrowed(parent_tool_call_id),
            },
            Self::CodeCell {
                cell,
                owner,
                parent_operation_id,
                parent_tool_call_id,
            } => WireToolOrigin::CodeCell {
                cell: *cell,
                owner: owner.clone(),
                parent_operation_id: Cow::Borrowed(parent_operation_id),
                parent_tool_call_id: Cow::Borrowed(parent_tool_call_id),
            },
            Self::Standalone => WireToolOrigin::Standalone,
            Self::External {
                task,
                operation,
                package_id,
                entry_id,
                activation,
            } => WireToolOrigin::External {
                task: *task,
                operation: *operation,
                package_id: Cow::Borrowed(package_id),
                entry_id: Cow::Borrowed(entry_id),
                activation: Cow::Borrowed(activation),
            },
            Self::HostSdk {
                package_id,
                entry_id,
                activation,
                parent,
            } => WireToolOrigin::HostSdk {
                package_id: Cow::Borrowed(package_id),
                entry_id: Cow::Borrowed(entry_id),
                activation: Cow::Borrowed(activation),
                parent_operation_id: parent
                    .as_ref()
                    .map(|parent| Cow::Borrowed(parent.operation_id())),
                parent_relationship: match parent {
                    Some(HostSdkParent::EvaluationObserver { epoch, .. }) => {
                        Some(HostSdkRelationship::EvaluationObserver {
                            epoch: Cow::Borrowed(epoch),
                        })
                    }
                    _ => None,
                },
            },
        };
        origin.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ToolOrigin {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match WireToolOrigin::deserialize(deserializer)? {
            WireToolOrigin::Provider { link } => Self::Provider { link },
            WireToolOrigin::CodeMode {
                cell,
                owner,
                parent_operation_id,
                parent_tool_call_id,
            } => Self::CodeMode {
                cell,
                owner,
                parent_operation_id: parent_operation_id.into_owned(),
                parent_tool_call_id: parent_tool_call_id.into_owned(),
            },
            WireToolOrigin::CodeCell {
                cell,
                owner,
                parent_operation_id,
                parent_tool_call_id,
            } => Self::CodeCell {
                cell,
                owner,
                parent_operation_id: parent_operation_id.into_owned(),
                parent_tool_call_id: parent_tool_call_id.into_owned(),
            },
            WireToolOrigin::Standalone => Self::Standalone,
            WireToolOrigin::External {
                task,
                operation,
                package_id,
                entry_id,
                activation,
            } => Self::External {
                task,
                operation,
                package_id: package_id.into_owned(),
                entry_id: entry_id.into_owned(),
                activation: activation.into_owned(),
            },
            WireToolOrigin::HostSdk {
                package_id,
                entry_id,
                activation,
                parent_operation_id,
                parent_relationship,
            } => {
                let parent = match (parent_operation_id, parent_relationship) {
                    (None, None) => None,
                    (Some(operation_id), None) => Some(HostSdkParent::NestedEffect {
                        operation_id: operation_id.into_owned(),
                    }),
                    (
                        Some(operation_id),
                        Some(HostSdkRelationship::EvaluationObserver { epoch }),
                    ) => Some(HostSdkParent::EvaluationObserver {
                        operation_id: operation_id.into_owned(),
                        epoch: epoch.into_owned(),
                    }),
                    (None, Some(_)) => {
                        return Err(serde::de::Error::custom(
                            "Host SDK relationship requires a parent operation",
                        ));
                    }
                };
                Self::HostSdk {
                    package_id: package_id.into_owned(),
                    entry_id: entry_id.into_owned(),
                    activation: activation.into_owned(),
                    parent,
                }
            }
        })
    }
}

impl schemars::JsonSchema for ToolOrigin {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("ToolOrigin")
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <WireToolOrigin<'_> as schemars::JsonSchema>::json_schema(generator)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HostSdkParent {
    NestedEffect {
        operation_id: String,
    },
    /// The parent observes an independently owned effect admitted in this epoch.
    /// Its settlement does not establish the effect's physical completion.
    EvaluationObserver {
        operation_id: String,
        epoch: String,
    },
}

impl HostSdkParent {
    pub fn operation_id(&self) -> &str {
        match self {
            Self::NestedEffect { operation_id } | Self::EvaluationObserver { operation_id, .. } => {
                operation_id
            }
        }
    }
}

impl ToolCallIdentity {
    pub fn provider_key(&self) -> Option<crate::durable::ToolKey> {
        match &self.origin {
            ToolOrigin::Provider { link } => Some(crate::durable::ToolKey {
                attempt: link.attempt,
                call: self.tool_call_id.clone(),
            }),
            _ => None,
        }
    }

    pub fn provider(link: crate::durable::AgentStepLink, tool_call_id: String) -> Self {
        Self {
            tool_call_id,
            origin: ToolOrigin::Provider { link },
        }
    }

    pub fn standalone(tool_call_id: String) -> Self {
        Self {
            tool_call_id,
            origin: ToolOrigin::Standalone,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ToolResultTier {
    ObservedReceipt = 1,
    RecordedReturn = 2,
    AcceptedOutcome = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ToolResultRank {
    pub known_settlement: bool,
    pub tier: ToolResultTier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolHistoryStage {
    Start { reusable: bool },
    Result(ToolResultRank),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolStageResolution<A> {
    Collision,
    Resolved { call: Option<A>, winner: Option<A> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolStageReducer<A> {
    collision: bool,
    call: Option<A>,
    winner: Option<A>,
    best_rank: Option<ToolResultRank>,
}

impl<A> Default for ToolStageReducer<A> {
    fn default() -> Self {
        Self {
            collision: false,
            call: None,
            winner: None,
            best_rank: None,
        }
    }
}

impl<A: PartialEq> ToolStageReducer<A> {
    pub fn is_collision(&self) -> bool {
        self.collision
    }

    pub fn observe(&mut self, address: A, stage: Option<ToolHistoryStage>) {
        if self.collision {
            return;
        }
        match stage {
            Some(ToolHistoryStage::Start { reusable }) => {
                if let Some(existing) = &self.call {
                    if reusable && *existing != address {
                        self.collision = true;
                    }
                } else {
                    self.call = Some(address);
                }
            }
            Some(ToolHistoryStage::Result(rank))
                if self.best_rank.is_none_or(|best| rank >= best) =>
            {
                self.best_rank = Some(rank);
                self.winner = Some(address);
            }
            Some(ToolHistoryStage::Result(_)) | None => {}
        }
    }

    pub fn finish(self) -> ToolStageResolution<A> {
        if self.collision {
            ToolStageResolution::Collision
        } else {
            ToolStageResolution::Resolved {
                call: self.call,
                winner: self.winner,
            }
        }
    }
}

enum ToolOperation<'a> {
    Provider(crate::durable::ModelAttemptId, &'a str),
    Child(crate::cells::CellId, uuid::Uuid),
    Executor(crate::durable::ExternalTaskId, &'a str),
    External(crate::external_effects::ExternalEffectKey),
}

pub fn fact_tool_use_id(
    run: crate::durable::RunId,
    fact: &crate::durable::Fact,
) -> Option<(String, bool)> {
    let (operation, start) = tool_identity(fact)?;
    let operation = match operation {
        ToolOperation::Provider(attempt, call) => format!("{attempt}:{call}"),
        ToolOperation::Child(cell, operation) => format!("cell:{cell}:{operation}"),
        ToolOperation::Executor(task, call) => format!("{task}:{call}"),
        ToolOperation::External(key) => format!("external:{}:{}", key.task, key.operation),
    };
    Some((tool_use_id(run, &operation), start))
}

fn tool_identity(fact: &crate::durable::Fact) -> Option<(ToolOperation<'_>, bool)> {
    use crate::{
        cells::CellEvent, durable::Fact, executor::Output, external_effects::ExternalEffectEvent,
        model::ModelPart,
    };
    use ToolOperation::*;
    let (operation, start) = match fact {
        Fact::ModelObserved {
            attempt,
            part: ModelPart::ToolCall { call },
            ..
        } => (Provider(*attempt, &call.id), true),
        Fact::ModelObserved {
            attempt,
            part: ModelPart::ToolResult { id, .. },
            ..
        } => (Provider(*attempt, id), false),
        Fact::ToolsLoaded { tool, .. }
        | Fact::HostToolResultRecorded { tool, .. }
        | Fact::ToolDecided { tool, .. }
        | Fact::ToolAdmitted { tool, .. }
        | Fact::ToolPreventedBeforeHostAdmission { tool, .. }
        | Fact::ApprovalConsumed { tool, .. }
        | Fact::ToolOriginalBound { tool, .. }
        | Fact::LocalToolReturned { tool, .. }
        | Fact::OperationObserved { tool, .. }
        | Fact::ToolResultAccepted { tool, .. }
        | Fact::ApprovalRecorded { tool, .. }
        | Fact::ApprovalRefused { tool, .. } => (Provider(tool.attempt, &tool.call), false),
        Fact::Cell { event } => match event {
            CellEvent::ChildPrepared {
                cell, operation, ..
            } => (Child(*cell, *operation), true),
            CellEvent::ChildDisplayRecorded {
                cell, operation, ..
            }
            | CellEvent::ChildRejected {
                cell, operation, ..
            }
            | CellEvent::ChildApprovalRecorded {
                cell, operation, ..
            }
            | CellEvent::ChildApprovalConsumed {
                cell, operation, ..
            }
            | CellEvent::ChildAdmitted {
                cell, operation, ..
            }
            | CellEvent::ChildBound {
                cell, operation, ..
            }
            | CellEvent::ChildResultRecorded {
                cell, operation, ..
            }
            | CellEvent::LocalChildReturned {
                cell, operation, ..
            }
            | CellEvent::ChildObserved {
                cell, operation, ..
            } => (Child(*cell, *operation), false),
            _ => return None,
        },
        Fact::ExternalTaskObserved { task, output, .. } => match output {
            Output::ToolStart { tool_call_id, .. } => (Executor(*task, tool_call_id), true),
            Output::ToolProgress { tool_call_id, .. } | Output::ToolResult { tool_call_id, .. } => {
                (Executor(*task, tool_call_id), false)
            }
            _ => return None,
        },
        Fact::ExternalEffect { event } => {
            let key = event.key();
            // external_effects::persist enforces descriptor.operation_id == "external:{task}:{operation}"
            // within the same transaction, so tool_identity does not need to re-decode the descriptor.
            (
                External(key),
                matches!(event, ExternalEffectEvent::Prepared { .. }),
            )
        }
        _ => return None,
    };
    Some((operation, start))
}

pub fn tool_history_stage(
    fact: &crate::durable::Fact,
    external_settlement: Option<ToolSettlement>,
) -> Option<ToolHistoryStage> {
    use crate::{
        cells::CellEvent,
        durable::{AcceptedResult, Fact},
        executor::Output,
        external_effects::ExternalEffectEvent,
        model::ModelPart,
        operation::recorded_settlement,
        tool_output::ended_unknown_diagnostic,
    };
    let (operation, start) = tool_identity(fact)?;
    if start {
        return Some(ToolHistoryStage::Start {
            reusable: matches!(operation, ToolOperation::Executor(..)),
        });
    }
    let (known_settlement, tier) = match fact {
        Fact::ModelObserved {
            part: ModelPart::ToolResult { .. },
            ..
        }
        | Fact::HostToolResultRecorded { .. }
        | Fact::Cell {
            event: CellEvent::ChildResultRecorded { .. } | CellEvent::ChildRejected { .. },
        }
        | Fact::ExternalTaskObserved {
            output: Output::ToolResult { .. },
            ..
        } => (true, ToolResultTier::RecordedReturn),
        Fact::LocalToolReturned { settlement, .. }
        | Fact::Cell {
            event: CellEvent::LocalChildReturned { settlement, .. },
        } => (
            *settlement != ToolSettlement::Unknown,
            ToolResultTier::RecordedReturn,
        ),
        Fact::ToolResultAccepted { outcome, .. } => match outcome {
            AcceptedResult::ProviderOutcomeUnknown
            | AcceptedResult::OutcomeUnknown
            | AcceptedResult::RiskAdjudicated { .. } => (false, ToolResultTier::AcceptedOutcome),
            AcceptedResult::CellRecovered { .. } => (true, ToolResultTier::RecordedReturn),
            _ => (true, ToolResultTier::AcceptedOutcome),
        },
        Fact::OperationObserved { reply, .. }
        | Fact::Cell {
            event: CellEvent::ChildObserved { reply, .. },
        } => (
            recorded_settlement(reply)? != ToolSettlement::Unknown,
            ToolResultTier::ObservedReceipt,
        ),
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Observed { observation, .. },
        } => {
            ended_unknown_diagnostic(observation)?;
            (false, ToolResultTier::RecordedReturn)
        }
        Fact::ExternalEffect {
            event: ExternalEffectEvent::Returned { .. },
        } => (
            external_settlement != Some(ToolSettlement::Unknown),
            ToolResultTier::RecordedReturn,
        ),
        _ => return None,
    };
    Some(ToolHistoryStage::Result(ToolResultRank {
        known_settlement,
        tier,
    }))
}

#[cfg(test)]
mod history_stage_invariants {
    use super::{
        ToolHistoryStage, ToolResultRank, ToolResultTier, ToolSettlement, ToolStageReducer,
        ToolStageResolution::*, tool_history_stage,
    };
    use crate::{
        durable::{
            AcceptedResult, BlockerId, ContentRef, ExternalTaskId, Fact, ModelAttemptId, ToolKey,
        },
        executor::Output,
        model::{ModelPart, ModelToolCall, ToolInput},
    };

    fn reduce_facts(facts: &[Fact]) -> super::ToolStageResolution<usize> {
        let mut reducer = ToolStageReducer::default();
        for (idx, fact) in facts.iter().enumerate() {
            reducer.observe(idx, tool_history_stage(fact, None));
        }
        reducer.finish()
    }

    #[test]
    fn provider_duplicate_start_and_unknown_acceptance_preserve_known_winner() {
        let attempt = ModelAttemptId::new();
        let tool = ToolKey {
            attempt,
            call: "c1".into(),
        };
        let call = |index| Fact::ModelObserved {
            attempt,
            index,
            continuation: None,
            part: ModelPart::ToolCall {
                call: ModelToolCall {
                    id: "c1".into(),
                    name: "shell".into(),
                    input: ToolInput::Json(serde_json::json!({})),
                    provider_options: None,
                    provider_executed: false,
                },
            },
        };
        let dummy = ContentRef {
            digest: "sha256-00".into(),
            bytes: 2,
        };
        let facts = [
            call(0),
            Fact::LocalToolReturned {
                tool: tool.clone(),
                result: dummy.clone(),
                is_error: false,
                settlement: ToolSettlement::Returned,
                cell_observation: None,
            },
            call(1),
            Fact::ToolResultAccepted {
                tool,
                result: dummy,
                outcome: AcceptedResult::OutcomeUnknown,
            },
        ];
        assert_eq!(
            reduce_facts(&facts),
            Resolved {
                call: Some(0),
                winner: Some(1)
            }
        );
    }

    #[test]
    fn executor_reused_tool_start_triggers_collision() {
        let task = ExternalTaskId::new();
        let start = |index, name: &str| Fact::ExternalTaskObserved {
            task,
            index,
            output: Output::ToolStart {
                tool_call_id: "reused".into(),
                name: name.into(),
                input: serde_json::json!({}),
            },
            model_time_ms: None,
        };
        assert_eq!(reduce_facts(&[start(0, "a"), start(1, "b")]), Collision);
    }

    #[test]
    fn stage_reduction_matches_every_prefix() {
        use ToolHistoryStage::{Result, Start};
        use ToolResultTier::*;
        let risk = Fact::ToolResultAccepted {
            tool: ToolKey {
                attempt: ModelAttemptId::new(),
                call: "fixture".into(),
            },
            result: ContentRef {
                digest: "sha256-00".into(),
                bytes: 2,
            },
            outcome: AcceptedResult::RiskAdjudicated {
                blocker: BlockerId::new(),
            },
        };
        let tiers = [ObservedReceipt, RecordedReturn, AcceptedOutcome];
        for reusable in [false, true] {
            for mut digits in 0..7_usize.pow(5) {
                let stream: [_; 5] = std::array::from_fn(|_| {
                    let event = digits % 7;
                    digits /= 7;
                    event.checked_sub(1).map(|rank| (rank >= 3, rank % 3))
                });
                let mut reducer = ToolStageReducer::default();
                for (seq, rank) in stream.into_iter().enumerate() {
                    let stage = rank.map_or(Start { reusable }, |(known_settlement, tier)| {
                        Result(ToolResultRank {
                            known_settlement,
                            tier: tiers[tier],
                        })
                    });
                    let stage = if rank == Some((false, 2)) {
                        tool_history_stage(&risk, None)
                    } else {
                        Some(stage)
                    };
                    reducer.observe(seq, stage);
                    let prefix = &stream[..=seq];
                    let expected =
                        if reusable && prefix.iter().filter(|rank| rank.is_none()).count() >= 2 {
                            Collision
                        } else {
                            Resolved {
                                call: prefix.iter().position(Option::is_none),
                                winner: prefix
                                    .iter()
                                    .enumerate()
                                    .filter_map(|(seq, rank)| rank.map(|rank| (rank, seq)))
                                    .max()
                                    .map(|(_, seq)| seq),
                            }
                        };
                    assert_eq!(reducer.clone().finish(), expected, "{prefix:?}");
                }
            }
        }
    }
}
