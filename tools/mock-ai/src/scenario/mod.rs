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

//! Deterministic canonical semantic scenario engine for fair multi-harness benchmarking.

mod output;
pub mod tools;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handler::{HandlerFuture, TurnContext, TurnDecision, TurnHandler};
use crate::plan::{
    CompactionOutput, FinishReason, HttpErrorSpec, ToolCallPayload, ToolCallSpec, TurnEvent,
    TurnPlan,
};
use crate::protocol::{
    NormalizedMessage, NormalizedMessageKind, NormalizedRequest, NormalizedRole, Protocol,
};
use crate::schema_synth::{
    WirePoisonConfig, context_overflow_error, overloaded_error, payload_too_large_error,
    previous_response_not_found_error, rate_limit_error,
};

use self::tools::{
    BadBinding, Binding, CallPayload, EditHunk, ToolAction, ToolBindError, ToolCatalog,
    ValidatorCache, shell_quote,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BenchmarkTrack {
    Native,
    SharedMcp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioSpec {
    pub version: u32,
    pub scenario: String,
    pub seed: u64,
    pub fixture: String,
    pub track: BenchmarkTrack,
    pub steps: Vec<ScenarioStep>,
    #[serde(default)]
    pub faults: Vec<ScheduledFault>,
    #[serde(default)]
    pub fixtures: BTreeMap<String, FixtureDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioStep {
    pub id: String,
    #[serde(flatten)]
    pub action: CanonicalAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CanonicalAction {
    ReadFile {
        path: String,
        expect_marker: String,
    },
    WriteFile {
        path: String,
        content: String,
    },
    EditFile {
        path: String,
        old: String,
        new: String,
    },
    Shell {
        command_id: String,
        #[serde(default)]
        command: String,
    },
    ParallelBatch(Vec<CanonicalAction>),
    LargeOutput {
        fixture: String,
        bytes: usize,
    },
    BadToolCall {
        mode: BadToolMode,
        expect_handling: FailureHandling,
    },
    UnknownTool {
        name: String,
        expect_handling: FailureHandling,
    },
    TriggerCompaction {
        mode: CompactionMode,
        proof_marker: String,
    },
    FinalAnswer {
        text: String,
        #[serde(default)]
        expect_markers: Vec<String>,
        /// The client sends a user message containing this text in the same
        /// conversation after this answer; the scenario continues with the next step.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        then_user_message: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FixtureDef {
    File { path: String, content: String },
    Command { command: String },
    LargeOutput { pattern: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BadToolMode {
    MissingRequired,
    WrongType,
    MalformedJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureHandling {
    ToolError,
    ProtocolRejection,
    HarnessTermination,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RunnerObservationKind {
    ProtocolRejection,
    HarnessTermination,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerObservation {
    pub session_id: String,
    pub attempt: u32,
    pub call_id: String,
    pub kind: RunnerObservationKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum CompactionMode {
    Native,
    ContextOverflow {
        actual_bytes: usize,
        limit_bytes: usize,
    },
    Prompt,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledFault {
    pub step: String,
    pub attempt: u32,
    #[serde(default)]
    pub at: FaultBoundary,
    pub emit: FaultKind,
    #[serde(
        default,
        alias = "retry_after_ms",
        skip_serializing_if = "Option::is_none"
    )]
    pub retry_after_ms: Option<u64>,
}

impl ScheduledFault {
    pub(crate) fn id(&self) -> String {
        fault_id(&self.step, self.attempt, self.emit)
    }
}

pub(crate) fn fault_id(step: &str, attempt: u32, fault: FaultKind) -> String {
    format!("{step}/{attempt}:{fault:?}")
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FaultBoundary {
    #[default]
    BeforeHeaders,
    AfterFirstCompleteCall,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FaultKind {
    Http429,
    Http503,
    PayloadTooLarge,
    PreviousResponseNotFound,
    Eof,
    Disconnect,
}

#[derive(Debug, thiserror::Error)]
pub enum ScenarioSpecError {
    #[error("invalid scenario: {0}")]
    Invalid(String),
    #[error("invalid JSON scenario: {0}")]
    Json(#[from] serde_json::Error),
    #[cfg(feature = "rules")]
    #[error("invalid YAML scenario: {0}")]
    Yaml(String),
}

impl ScenarioSpec {
    pub fn new(
        scenario: impl Into<String>,
        seed: u64,
        fixture: impl Into<String>,
        track: BenchmarkTrack,
    ) -> Self {
        Self {
            version: 1,
            scenario: scenario.into(),
            seed,
            fixture: fixture.into(),
            track,
            steps: Vec::new(),
            faults: Vec::new(),
            fixtures: BTreeMap::new(),
        }
    }

    pub fn with_step(mut self, id: impl Into<String>, action: CanonicalAction) -> Self {
        self.steps.push(ScenarioStep {
            id: id.into(),
            action,
        });
        self
    }

    pub fn with_fault(mut self, fault: ScheduledFault) -> Self {
        self.faults.push(fault);
        self
    }

    pub fn with_fixture(mut self, id: impl Into<String>, fixture: FixtureDef) -> Self {
        self.fixtures.insert(id.into(), fixture);
        self
    }

    pub fn from_json_str(source: &str) -> Result<Self, ScenarioSpecError> {
        let spec: Self = serde_json::from_str(source)?;
        spec.validate()?;
        Ok(spec)
    }

    #[cfg(feature = "rules")]
    pub fn from_yaml_str(source: &str) -> Result<Self, ScenarioSpecError> {
        let mut docs = yaml_rust2::YamlLoader::load_from_str(source)
            .map_err(|error| ScenarioSpecError::Yaml(error.to_string()))?;
        if docs.len() != 1 {
            return Err(ScenarioSpecError::Yaml("expected one YAML document".into()));
        }
        let spec: Self = serde_json::from_value(yaml_value(docs.remove(0))?)?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), ScenarioSpecError> {
        self.compile().map(drop)
    }

    fn compile(&self) -> Result<CompiledSpec, ScenarioSpecError> {
        use CanonicalAction as Action;
        let invalid = |message: &str| ScenarioSpecError::Invalid(message.into());
        if self.version != 1 || self.scenario.trim().is_empty() || self.fixture.trim().is_empty() {
            return Err(invalid(
                "expected version 1 and nonempty scenario and fixture names",
            ));
        }
        if !matches!(
            self.steps.last().map(|step| &step.action),
            Some(Action::FinalAnswer { .. })
        ) {
            return Err(invalid("the last step must be a final answer"));
        }

        let mut files = BTreeMap::new();
        for (id, fixture) in &self.fixtures {
            if id.trim().is_empty() {
                return Err(invalid("empty fixture ID"));
            }
            match fixture {
                FixtureDef::File { path, content } => {
                    if !valid_path(path) || files.insert(path.as_str(), content.clone()).is_some() {
                        return Err(invalid(&format!(
                            "invalid or duplicate fixture file path {path:?}"
                        )));
                    }
                }
                FixtureDef::Command { command }
                    if command.trim().is_empty() || command.contains('\0') =>
                {
                    return Err(invalid(&format!("empty or invalid command fixture {id:?}")));
                }
                FixtureDef::LargeOutput { pattern }
                    if pattern.is_empty() || pattern.contains('\0') =>
                {
                    return Err(invalid(&format!(
                        "empty or invalid large-output pattern {id:?}"
                    )));
                }
                _ => {}
            }
        }

        let mut step_ids = HashMap::new();
        let mut edit_hunks = Vec::with_capacity(self.steps.len());
        for (index, step) in self.steps.iter().enumerate() {
            if step.id.trim().is_empty() || step_ids.insert(step.id.as_str(), index).is_some() {
                return Err(invalid(&format!(
                    "empty or duplicate step ID {:?}",
                    step.id
                )));
            }
            let fail = |message: &str| invalid(&format!("step {:?}: {message}", step.id));
            let actions = match &step.action {
                Action::ParallelBatch(actions) if !actions.is_empty() => actions.as_slice(),
                Action::ParallelBatch(_) => return Err(fail("empty parallel batch")),
                _ => std::slice::from_ref(&step.action),
            };
            if matches!(step.action, Action::ParallelBatch(_)) {
                let mut paths = HashMap::new();
                for action in actions {
                    let access = match action {
                        Action::ReadFile { path, .. } => Some((path, false)),
                        Action::WriteFile { path, .. } | Action::EditFile { path, .. } => {
                            Some((path, true))
                        }
                        Action::Shell { .. } | Action::LargeOutput { .. } => None,
                        _ => {
                            return Err(fail(
                                "parallel batch allows only independent file, shell and output actions",
                            ));
                        }
                    };
                    if let Some((path, writes)) = access
                        && let Some(previous_writes) = paths.insert(path, writes)
                        && (writes || previous_writes)
                    {
                        return Err(fail(&format!("parallel file access conflicts at {path:?}")));
                    }
                }
            }
            let mut hunks = BTreeMap::new();
            for (slot, action) in actions.iter().enumerate() {
                match action {
                    Action::ReadFile {
                        path,
                        expect_marker,
                    } => {
                        if !valid_path(path)
                            || expect_marker.is_empty()
                            || !files
                                .get(path.as_str())
                                .is_some_and(|content| content.contains(expect_marker))
                        {
                            return Err(fail(&format!(
                                "read fixture {path:?} is missing its expected marker"
                            )));
                        }
                    }
                    Action::WriteFile { path, content } => {
                        if !valid_path(path) {
                            return Err(fail(&format!("invalid write path {path:?}")));
                        }
                        files.insert(path, content.clone());
                    }
                    Action::EditFile { path, old, new } => {
                        let content = files.get_mut(path.as_str()).ok_or_else(|| {
                            fail(&format!("edit references missing fixture file {path:?}"))
                        })?;
                        let hunk = EditHunk::new(content, old, new)
                            .map_err(|err| fail(&err.to_string()))?;
                        *content = content.replacen(old, new, 1);
                        hunks.insert(slot, hunk);
                    }
                    Action::Shell {
                        command_id,
                        command,
                    } => match self.fixtures.get(command_id) {
                        Some(FixtureDef::Command { command: fixture })
                            if command.is_empty() || command == fixture => {}
                        _ => {
                            return Err(fail(&format!(
                                "missing or mismatched command fixture {command_id:?}"
                            )));
                        }
                    },
                    Action::LargeOutput { fixture, bytes } => {
                        if *bytes == 0
                            || !matches!(
                                self.fixtures.get(fixture),
                                Some(FixtureDef::LargeOutput { .. })
                            )
                        {
                            return Err(fail(&format!(
                                "missing large-output fixture or invalid size: {fixture:?}"
                            )));
                        }
                    }
                    Action::UnknownTool { name, .. }
                        if name.is_empty()
                            || !name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
                    {
                        return Err(fail("unknown tool name must be a nonempty tool identifier"));
                    }
                    Action::TriggerCompaction { proof_marker, mode } => {
                        if proof_marker.trim().is_empty()
                            || matches!(mode, CompactionMode::ContextOverflow { actual_bytes, limit_bytes } if actual_bytes <= limit_bytes)
                        {
                            return Err(fail("invalid compaction marker or context limit"));
                        }
                    }
                    Action::FinalAnswer {
                        text,
                        expect_markers,
                        then_user_message,
                    } => {
                        let last = index + 1 == self.steps.len();
                        if last == then_user_message.is_some()
                            || text.trim().is_empty()
                            || expect_markers
                                .iter()
                                .any(|marker| marker.is_empty() || !text.contains(marker))
                        {
                            return Err(fail(
                                "only the last final answer has no next user message, and each contains its expected markers",
                            ));
                        }
                        if let Some(message) = then_user_message {
                            let next_is_final =
                                matches!(self.steps[index + 1].action, Action::FinalAnswer { .. });
                            if message.trim().is_empty() || index == 0 || next_is_final {
                                return Err(fail(
                                    "a next user message must be nonempty, and every message needs a tool step before its final answer",
                                ));
                            }
                        }
                    }
                    Action::BadToolCall { .. } | Action::UnknownTool { .. } => {}
                    Action::ParallelBatch(_) => unreachable!("nested batches rejected above"),
                }
            }
            edit_hunks.push(hunks);
        }

        let finals = self
            .steps
            .iter()
            .filter_map(|step| match &step.action {
                Action::FinalAnswer {
                    text,
                    expect_markers,
                    ..
                } => Some((text, expect_markers)),
                _ => None,
            })
            .collect::<Vec<_>>();
        if finals.len() > 1 {
            // A replayed earlier answer must never pass the check of a later message.
            let ambiguous = finals.iter().enumerate().any(|(i, (_, markers))| {
                markers.is_empty()
                    || finals.iter().enumerate().any(|(j, (other, _))| {
                        i != j && markers.iter().any(|marker| other.contains(marker.as_str()))
                    })
            });
            if ambiguous {
                return Err(invalid(
                    "each final answer needs expected markers that no other final answer contains",
                ));
            }
            if self
                .steps
                .iter()
                .any(|step| matches!(step.action, Action::TriggerCompaction { .. }))
            {
                return Err(invalid(
                    "a scenario with several user messages cannot trigger compaction",
                ));
            }
        }

        let mut faults = HashMap::new();
        for (index, fault) in self.faults.iter().enumerate() {
            let step = *step_ids.get(fault.step.as_str()).ok_or_else(|| {
                invalid(&format!("fault references unknown step {:?}", fault.step))
            })?;
            if fault.attempt == 0 || faults.insert((step, fault.attempt), index).is_some() {
                return Err(invalid(&format!(
                    "invalid or duplicate fault attempt for {:?}",
                    fault.step
                )));
            }
            if fault.retry_after_ms.is_some()
                && !matches!(fault.emit, FaultKind::Http429 | FaultKind::Http503)
            {
                return Err(invalid("retryAfterMs requires an http429 or http503 fault"));
            }
            let action = &self.steps[step].action;
            let streams = matches!(fault.emit, FaultKind::Eof | FaultKind::Disconnect);
            if fault.at == FaultBoundary::AfterFirstCompleteCall
                && (!streams
                    || matches!(
                        action,
                        Action::FinalAnswer { .. } | Action::TriggerCompaction { .. }
                    ))
            {
                return Err(invalid(&format!(
                    "fault cannot fire after a tool call in {:?}",
                    fault.step
                )));
            }
        }
        Ok(CompiledSpec { edit_hunks, faults })
    }
}

#[cfg(feature = "rules")]
fn yaml_value(value: yaml_rust2::Yaml) -> Result<Value, ScenarioSpecError> {
    use yaml_rust2::Yaml;
    match value {
        Yaml::Null => Ok(Value::Null),
        Yaml::Boolean(value) => Ok(Value::Bool(value)),
        Yaml::Integer(value) => Ok(value.into()),
        Yaml::String(value) => Ok(value.into()),
        Yaml::Real(value) => Ok(serde_json::from_str(&value)?),
        Yaml::Array(items) => items.into_iter().map(yaml_value).collect(),
        Yaml::Hash(entries) => entries
            .into_iter()
            .map(|(key, value)| {
                let Yaml::String(key) = key else {
                    return Err(ScenarioSpecError::Yaml("expected a string key".into()));
                };
                Ok((key, yaml_value(value)?))
            })
            .collect::<Result<serde_json::Map<_, _>, _>>()
            .map(Value::Object),
        _ => Err(ScenarioSpecError::Yaml("unsupported YAML value".into())),
    }
}

struct CompiledSpec {
    edit_hunks: Vec<BTreeMap<usize, EditHunk>>,
    faults: HashMap<(usize, u32), usize>,
}

pub(crate) fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\0', '\r', '\n', '\\', ':'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(crate) fn digest<T: Hash + ?Sized>(value: &T) -> u64 {
    let mut hash = std::hash::DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(pub usize);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequestKey {
    pub parent_revision: Revision,
    pub turn_boundary_key: u64,
    pub pending_call_ids_digest: u64,
    pub constraint_digest: u64,
}

#[derive(Debug)]
pub struct IssuedDecision {
    pub revision: Revision,
    pub request_key: RequestKey,
    pub response_id: String,
    pub calls: Vec<IssuedCall>,
    pub recipe: PlanRecipe,
}

#[derive(Debug)]
pub struct IssuedCall {
    pub call_id: String,
    pub item_id: String,
    pub tool_name: String,
    transcript_args: Option<u64>,
    pub namespace: Option<String>,
    pub slots: Vec<usize>,
}

#[derive(Debug)]
pub struct PlanRecipe {
    step: usize,
    kind: PlanKind,
}

impl PlanRecipe {
    pub fn step_index(&self) -> usize {
        self.step
    }
}

#[derive(Debug)]
enum PlanKind {
    Tools(Vec<Binding>),
    BadTool(BadBinding),
    UnknownTool,
    Checkpoint,
    Final,
}

#[derive(Debug, Clone)]
pub enum ScenarioSessionState {
    AwaitingInput,
    AwaitingReceipts(PendingBatch),
    AwaitingRunnerObservation {
        revision: Revision,
        kind: RunnerObservationKind,
    },
    AwaitingCheckpoint(PendingCheckpoint),
    FinalIssued(FinalReceipt),
    Verified(CompletionProof),
    RunnerTerminated {
        revision: Revision,
    },
}

#[derive(Debug, Clone)]
pub struct PendingBatch {
    pub revision: Revision,
    pub outstanding: usize,
}

#[derive(Debug, Clone)]
pub struct PendingCheckpoint {
    pub revision: Revision,
    pub checkpoint_id: String,
    pub proof_marker: String,
    pub evidence_kind: CheckpointEvidenceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointEvidenceKind {
    NativeCompaction,
    ClientSummary,
}

impl From<CompactionMode> for CheckpointEvidenceKind {
    fn from(mode: CompactionMode) -> Self {
        match mode {
            CompactionMode::Native => Self::NativeCompaction,
            CompactionMode::ContextOverflow { .. } | CompactionMode::Prompt => Self::ClientSummary,
        }
    }
}

impl FailureHandling {
    fn runner_observation(self) -> Option<RunnerObservationKind> {
        match self {
            Self::ToolError => None,
            Self::ProtocolRejection => Some(RunnerObservationKind::ProtocolRejection),
            Self::HarnessTermination => Some(RunnerObservationKind::HarnessTermination),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FinalReceipt {
    pub revision: Revision,
    pub response_id: String,
}

#[derive(Debug, Clone)]
pub struct CompletionProof {
    pub response_id: String,
    pub observed_markers: BTreeSet<String>,
}

#[derive(Debug)]
pub struct ScenarioEvaluation {
    pub decision: Arc<IssuedDecision>,
    pub attempt: u32,
    pub replayed: bool,
    /// Calls settled by a receipt or an explicit pre-execution argument rejection.
    pub confirmed_call_ids: Vec<String>,
    pub(crate) rejected_argument_call_id: Option<String>,
    pub adopted_checkpoint_id: Option<String>,
    pub fault: Option<FaultKind>,
    pub plan: TurnPlan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReceiptOutcome {
    Success,
    ToolError,
}

#[derive(Debug, Clone, Copy)]
pub struct ToolReceipt<'a> {
    pub call_id: &'a str,
    pub result: &'a Value,
    pub outcome: ReceiptOutcome,
}

#[derive(Debug, Clone, Copy)]
pub struct CheckpointReceipt<'a> {
    pub checkpoint_id: &'a str,
    pub proof_marker: &'a str,
    pub kind: CheckpointEvidenceKind,
}

pub struct ScenarioRequest<'a> {
    pub catalog: &'a ToolCatalog,
    pub protocol: Protocol,
    pub parent_response_id: Option<&'a str>,
    pub turn_boundary: Option<&'a str>,
    pub messages: &'a [NormalizedMessage],
    pub receipts: &'a [ToolReceipt<'a>],
    pub checkpoint: Option<CheckpointReceipt<'a>>,
    pub tool_choice: &'a Value,
    dsh_history: bool,
    opencode_history: bool,
    pub allow_parallel_tools: bool,
    pub native_compaction: bool,
    /// Tool named by an explicit client-side argument correction.
    pub argument_rejection: Option<&'a str>,
}

impl<'a> ScenarioRequest<'a> {
    pub fn new(catalog: &'a ToolCatalog, protocol: Protocol) -> Self {
        Self {
            catalog,
            protocol,
            parent_response_id: None,
            turn_boundary: None,
            messages: &[],
            receipts: &[],
            checkpoint: None,
            tool_choice: &Value::Null,
            dsh_history: false,
            opencode_history: false,
            allow_parallel_tools: true,
            native_compaction: protocol.is_responses(),
            argument_rejection: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ScenarioError {
    #[error("unknown scenario session {0:?}")]
    UnknownSession(String),
    #[error("invalid or duplicate session registration {0:?}")]
    InvalidSession(String),
    #[error("previous response {0:?} does not belong to the session")]
    UnknownParent(String),
    #[error("receipt for call {0:?} belongs to a different session")]
    ForeignCall(String),
    #[error("receipt references unknown call {0:?}")]
    UnknownCall(String),
    #[error("receipt content changed for call {0:?}")]
    ChangedReceipt(String),
    #[error("unexpected receipt for call {call_id:?}: {reason}")]
    UnexpectedReceipt { call_id: String, reason: String },
    #[error("checkpoint evidence does not match an issued checkpoint")]
    InvalidCheckpoint,
    #[error("runner observation does not match the pending failure for call {0:?}")]
    InvalidRunnerObservation(String),
    #[error("the runner reported harness termination")]
    RunnerTerminated,
    #[error("completion proof does not match the issued final answer")]
    InvalidCompletionProof,
    #[error(transparent)]
    Bind(#[from] ToolBindError),
}

struct Session {
    id_scope: String,
    logical_lane: String,
    workspace: PathBuf,
    inner: Mutex<SessionData>,
}

struct SessionData {
    epoch: u64,
    step: usize,
    state: ScenarioSessionState,
    decisions: Vec<Publication>,
    by_request: HashMap<RequestKey, Revision>,
    by_response: HashMap<String, Revision>,
    by_call: HashMap<String, (Revision, usize)>,
    accepted: HashMap<String, (u64, Option<u64>)>,
    checkpoints: HashMap<String, (Revision, String, CompactionMode)>,
    delivered_summary: Option<String>,
    audit: ScenarioAudit,
}

#[derive(Clone, Copy, Default, Serialize)]
pub(crate) struct ScenarioAudit {
    pub transport_retries: u64,
    pub tool_error_recoveries: u64,
    pub large_output_verified: u64,
}

struct CellObservation {
    id: String,
    polls: u32,
}

struct Publication {
    cell: Option<CellObservation>,
    decision: Arc<IssuedDecision>,
    attempt: u32,
    runner_observation: Option<RunnerObservation>,
    arguments_rejected: bool,
    pending_fault: Option<FaultKind>,
}

impl Default for SessionData {
    fn default() -> Self {
        Self {
            epoch: 0,
            step: 0,
            state: ScenarioSessionState::AwaitingInput,
            decisions: Vec::new(),
            by_request: HashMap::new(),
            by_response: HashMap::new(),
            by_call: HashMap::new(),
            accepted: HashMap::new(),
            checkpoints: HashMap::new(),
            delivered_summary: None,
            audit: ScenarioAudit::default(),
        }
    }
}

pub struct ScenarioEngine {
    spec: ScenarioSpec,
    compiled: CompiledSpec,
    run_scope: String,
    run_id: String,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    registrations: AtomicU64,
    validators: ValidatorCache,
    chunk_chars: usize,
    wire_poison: WirePoisonConfig,
}

impl ScenarioEngine {
    pub fn new(spec: ScenarioSpec, run_id: impl AsRef<str>) -> Result<Self, ScenarioSpecError> {
        if run_id.as_ref().trim().is_empty() {
            return Err(ScenarioSpecError::Invalid("empty run ID".into()));
        }
        let compiled = spec.compile()?;
        Ok(Self {
            spec,
            compiled,
            run_scope: compact_hex(run_id.as_ref()),
            run_id: run_id.as_ref().into(),
            sessions: Mutex::new(HashMap::new()),
            registrations: AtomicU64::new(0),
            validators: ValidatorCache::default(),
            chunk_chars: 0,
            wire_poison: WirePoisonConfig::default(),
        })
    }

    pub(crate) fn with_streaming(
        mut self,
        chunk_chars: usize,
        wire_poison: WirePoisonConfig,
    ) -> Self {
        self.chunk_chars = chunk_chars;
        self.wire_poison = wire_poison;
        self
    }

    pub(crate) fn configure_streaming(&self, plan: &mut TurnPlan) {
        plan.wire_poison = self.wire_poison.clone();
        if self.chunk_chars != 0 {
            for event in &mut plan.events {
                match event {
                    TurnEvent::Text { chunk_chars, .. }
                    | TurnEvent::Reasoning { chunk_chars, .. } => *chunk_chars = self.chunk_chars,
                    TurnEvent::ToolCall(call) => call.chunk_chars = self.chunk_chars,
                    _ => {}
                }
            }
        }
    }

    pub fn register_session(
        &self,
        session_id: &str,
        logical_lane: impl Into<String>,
        workspace: impl Into<PathBuf>,
    ) -> Result<(), ScenarioError> {
        let workspace = workspace.into();
        let logical_lane = logical_lane.into();
        let mut sessions = self.sessions.lock().unwrap();
        if session_id.trim().is_empty()
            || logical_lane.trim().is_empty()
            || !workspace.is_absolute()
            || workspace.to_str().is_none()
            || sessions.contains_key(session_id)
        {
            return Err(ScenarioError::InvalidSession(session_id.into()));
        }
        sessions.insert(
            session_id.into(),
            Arc::new(Session {
                id_scope: format!(
                    "{}_{}_{:x}",
                    self.run_scope,
                    compact_hex(session_id),
                    self.registrations.fetch_add(1, Ordering::Relaxed)
                ),
                logical_lane,
                workspace,
                inner: Mutex::new(SessionData::default()),
            }),
        );
        Ok(())
    }

    pub fn state(&self, session_id: &str) -> Result<ScenarioSessionState, ScenarioError> {
        Ok(self
            .session(session_id)?
            .inner
            .lock()
            .unwrap()
            .state
            .clone())
    }

    pub fn record_runner_observation(
        &self,
        session_id: &str,
        observation: RunnerObservation,
    ) -> Result<(), ScenarioError> {
        let session = self.session(session_id)?;
        let mut data = session.inner.lock().unwrap();
        let invalid = || ScenarioError::InvalidRunnerObservation(observation.call_id.clone());
        if observation.session_id != session_id {
            return Err(invalid());
        }
        let &(revision, _) = data.by_call.get(&observation.call_id).ok_or_else(invalid)?;
        let publication = &data.decisions[revision.0 - 1];
        if publication.runner_observation.as_ref() == Some(&observation) {
            return Ok(());
        }
        if !matches!(data.state, ScenarioSessionState::AwaitingRunnerObservation {
            revision: pending_revision, kind
        } if pending_revision == revision && kind == observation.kind)
            || publication.attempt != observation.attempt
            || matches!(
                self.scheduled_fault(data.step, observation.attempt)
                    .map(|fault| fault.at),
                Some(FaultBoundary::BeforeHeaders)
            )
        {
            return Err(invalid());
        }

        data.state = match observation.kind {
            RunnerObservationKind::ProtocolRejection => {
                data.step += 1;
                ScenarioSessionState::AwaitingInput
            }
            RunnerObservationKind::HarnessTermination => {
                ScenarioSessionState::RunnerTerminated { revision }
            }
        };
        data.decisions[revision.0 - 1].runner_observation = Some(observation);
        data.epoch += 1;
        Ok(())
    }

    pub fn verify_completion(
        &self,
        session_id: &str,
        proof: CompletionProof,
    ) -> Result<(), ScenarioError> {
        let session = self.session(session_id)?;
        let CanonicalAction::FinalAnswer { expect_markers, .. } =
            &self.spec.steps.last().expect("validated final").action
        else {
            unreachable!("validated final");
        };
        if !expect_markers
            .iter()
            .all(|marker| proof.observed_markers.contains(marker))
        {
            return Err(ScenarioError::InvalidCompletionProof);
        }
        let mut data = session.inner.lock().unwrap();
        match &data.state {
            ScenarioSessionState::FinalIssued(final_receipt)
                if data.by_response.get(&proof.response_id) == Some(&final_receipt.revision) =>
            {
                data.epoch += 1;
                data.state = ScenarioSessionState::Verified(proof);
                Ok(())
            }
            ScenarioSessionState::Verified(known)
                if known.response_id == proof.response_id
                    && known.observed_markers == proof.observed_markers =>
            {
                Ok(())
            }
            _ => Err(ScenarioError::InvalidCompletionProof),
        }
    }

    pub fn remove_session(&self, session_id: &str) -> bool {
        self.sessions.lock().unwrap().remove(session_id).is_some()
    }

    fn session(&self, id: &str) -> Result<Arc<Session>, ScenarioError> {
        self.sessions
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| ScenarioError::UnknownSession(id.into()))
    }

    pub async fn evaluate_request(
        &self,
        session_id: &str,
        request: ScenarioRequest<'_>,
    ) -> Result<ScenarioEvaluation, ScenarioError> {
        let session = self.session(session_id)?;
        let receipts = request.receipts.iter().map(|receipt| ReceiptInput {
            call_id: receipt.call_id,
            result: receipt.result,
            evidence: ReceiptEvidence::Declared(receipt.outcome),
        });
        self.evaluate(&session, request, receipts, None).await
    }

    async fn evaluate<'a>(
        &self,
        session: &Session,
        request: ScenarioRequest<'_>,
        receipts: impl IntoIterator<Item = ReceiptInput<'a>>,
        history: Option<u64>,
    ) -> Result<ScenarioEvaluation, ScenarioError> {
        let receipts = prepare_receipts(receipts)?;
        let constraint_digest = digest(&(
            request.catalog.constraint_digest(request.tool_choice),
            request.allow_parallel_tools,
            request.native_compaction,
        ));
        let boundary = digest(&request.turn_boundary);
        loop {
            let mut proposal = session.inner.lock().unwrap().propose(
                session,
                &self.spec.steps,
                &request,
                &receipts,
                boundary,
                constraint_digest,
            )?;

            let verified_outputs = self
                .verify_receipts(session, &mut proposal.receipts, request.dsh_history)
                .await?;

            let prepared = match proposal.next {
                Next::Issue { step, revision } => self
                    .prepare_decision(session, &request, step, revision, &proposal.key, history)
                    .map(Some),
                Next::Replay(_) => Ok(None),
            };

            let (committed, prepared) = {
                let mut data = session.inner.lock().unwrap();
                if data.epoch != proposal.epoch {
                    continue;
                }
                match prepared {
                    Ok(prepared) => (
                        data.commit(
                            proposal,
                            prepared.as_ref().map(|(decision, _)| Arc::clone(decision)),
                            self,
                            verified_outputs,
                        ),
                        prepared,
                    ),
                    Err(error) => {
                        data.accept_progress(proposal, verified_outputs);
                        return Err(error);
                    }
                }
            };

            let fault = committed.fault;
            let plan = if let Some(fault) =
                fault.filter(|fault| fault.at == FaultBoundary::BeforeHeaders)
            {
                fault_plan(fault, request.protocol, request.parent_response_id)
            } else if let Some((_, plan)) = prepared {
                plan
            } else {
                self.materialize(
                    session,
                    &committed.decision,
                    &committed.outstanding,
                    request.protocol,
                )?
            };
            if constraint_digest != committed.decision.request_key.constraint_digest
                && matches!(committed.decision.recipe.kind, PlanKind::Tools(_))
                && !committed.outstanding.is_empty()
            {
                let catalog = request.catalog.with_tool_choice(request.tool_choice)?;
                if !request.allow_parallel_tools && committed.outstanding.len() > 1 {
                    return Err(ToolBindError::UnsupportedAction {
                        action: "parallel batch replay".into(),
                        differences: vec!["request disallows multiple tool calls".into()],
                    }
                    .into());
                }
                let PlanKind::Tools(bindings) = &committed.decision.recipe.kind else {
                    unreachable!()
                };
                for (event, &index) in plan.events.iter().zip(&committed.outstanding) {
                    if let TurnEvent::ToolCall(call) = event {
                        catalog.validate_replay(
                            &self.validators,
                            &bindings[index],
                            call.payload.as_ref().expect("typed scenario payload"),
                        )?;
                    }
                }
            }
            let mut plan = if let Some(fault) =
                fault.filter(|fault| fault.at == FaultBoundary::AfterFirstCompleteCall)
            {
                after_first_call(plan, fault.emit)
            } else {
                plan
            };
            let id = response_id(session, committed.decision.revision, history);
            if id != committed.decision.response_id {
                session
                    .inner
                    .lock()
                    .unwrap()
                    .by_response
                    .insert(id.clone(), committed.decision.revision);
            }
            plan.response_id = Some(id);
            self.configure_streaming(&mut plan);
            return Ok(ScenarioEvaluation {
                decision: committed.decision,
                attempt: committed.attempt,
                replayed: committed.replayed,
                confirmed_call_ids: committed.confirmed_call_ids,
                rejected_argument_call_id: committed.rejected_argument_call_id,
                adopted_checkpoint_id: committed.checkpoint_accepted.then(|| {
                    request
                        .checkpoint
                        .expect("accepted checkpoint evidence")
                        .checkpoint_id
                        .to_owned()
                }),
                fault: fault.map(|fault| fault.emit),
                plan,
            });
        }
    }

    fn scheduled_fault(&self, step: usize, attempt: u32) -> Option<&ScheduledFault> {
        self.compiled
            .faults
            .get(&(step, attempt))
            .map(|&index| &self.spec.faults[index])
    }

    fn actions(&self, step: usize) -> &[CanonicalAction] {
        let action = &self.spec.steps[step].action;
        match action {
            CanonicalAction::ParallelBatch(actions) => actions,
            _ => std::slice::from_ref(action),
        }
    }

    fn with_tool_actions<T>(
        &self,
        session: &Session,
        step: usize,
        f: impl FnOnce(&[ToolAction<'_>]) -> T,
    ) -> T {
        use CanonicalAction as Action;
        let actions = self.actions(step);
        let generated: Vec<_> = actions
            .iter()
            .enumerate()
            .map(|(slot, action)| {
                let Action::LargeOutput { fixture, bytes } = action else {
                    return None;
                };
                let FixtureDef::LargeOutput { pattern } = &self.spec.fixtures[fixture] else {
                    unreachable!("validated generator reference");
                };
                Some(large_output_command(
                    pattern,
                    *bytes,
                    self.workload_seed(session, step, slot),
                ))
            })
            .collect();
        let actions: Vec<_> = actions
            .iter()
            .zip(&generated)
            .enumerate()
            .map(|(slot, (action, output))| match action {
                Action::ReadFile { path, .. } => ToolAction::Read { path },
                Action::WriteFile { path, content } => ToolAction::Write { path, content },
                Action::EditFile { path, old, new } => ToolAction::Edit {
                    path,
                    old,
                    new,
                    hunk: &self.compiled.edit_hunks[step][&slot],
                },
                Action::Shell { command_id, .. } => {
                    let FixtureDef::Command { command } = &self.spec.fixtures[command_id] else {
                        unreachable!("validated command reference");
                    };
                    ToolAction::Shell {
                        command,
                        title: command_id,
                    }
                }
                Action::LargeOutput { fixture, .. } => ToolAction::LargeOutput {
                    command: output.as_deref().expect("generated large-output command"),
                    title: fixture,
                },
                _ => unreachable!("tool action"),
            })
            .collect();
        f(&actions)
    }

    fn workload_seed(&self, session: &Session, step: usize, slot: usize) -> u64 {
        // Length prefixes make the tuple unambiguous across hosts and Rust versions.
        let mut seed = 0xcbf29ce484222325u64;
        for part in [
            self.spec.seed.to_le_bytes().as_slice(),
            session.logical_lane.as_bytes(),
            self.spec.steps[step].id.as_bytes(),
            (slot as u64).to_le_bytes().as_slice(),
        ] {
            for byte in (part.len() as u64)
                .to_le_bytes()
                .into_iter()
                .chain(part.iter().copied())
            {
                seed = (seed ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            }
        }
        seed
    }

    pub fn spec(&self) -> &ScenarioSpec {
        &self.spec
    }

    fn prepare_decision(
        &self,
        session: &Session,
        request: &ScenarioRequest<'_>,
        step: usize,
        revision: Revision,
        key: &RequestKey,
        history: Option<u64>,
    ) -> Result<(Arc<IssuedDecision>, TurnPlan), ScenarioError> {
        use CanonicalAction as Action;
        let mut plan = None;
        let kind = match &self.spec.steps[step].action {
            Action::FinalAnswer { .. } => PlanKind::Final,
            Action::TriggerCompaction { mode, .. } => {
                if matches!(mode, CompactionMode::Native) && !request.native_compaction {
                    return Err(ToolBindError::UnsupportedAction {
                        action: "native compaction".into(),
                        differences: vec!["request has no native compaction support".into()],
                    }
                    .into());
                }
                PlanKind::Checkpoint
            }
            Action::BadToolCall { mode, .. } => {
                let catalog = request.catalog.with_tool_choice(request.tool_choice)?;
                let binding = catalog.bind_bad(
                    &self.validators,
                    *mode,
                    self.workload_seed(session, step, 0),
                )?;
                PlanKind::BadTool(binding)
            }
            Action::UnknownTool { name, .. } => {
                if request
                    .catalog
                    .declarations()
                    .iter()
                    .any(|tool| tool.name == *name)
                {
                    return Err(
                        ToolBindError::InvalidAction(format!("tool {name:?} is declared")).into(),
                    );
                }
                PlanKind::UnknownTool
            }
            _ => {
                let catalog = request.catalog.with_tool_choice(request.tool_choice)?;
                let bound = self.with_tool_actions(session, step, |actions| {
                    catalog.bind(
                        &self.validators,
                        self.spec.track,
                        &session.workspace,
                        actions,
                    )
                })?;
                if !request.allow_parallel_tools && bound.len() > 1 {
                    return Err(ToolBindError::UnsupportedAction {
                        action: "parallel batch".into(),
                        differences: vec!["request disallows multiple tool calls".into()],
                    }
                    .into());
                }
                let (bindings, payloads): (Vec<_>, Vec<_>) = bound
                    .into_iter()
                    .map(|call| (call.recipe, call.payload))
                    .unzip();
                plan = Some(payloads);
                PlanKind::Tools(bindings)
            }
        };
        let call = |index, name: &str, namespace: Option<&str>, slots: Vec<usize>| IssuedCall {
            call_id: format!("call_{}_{}_{}", session.id_scope, revision.0, index),
            item_id: format!("fc_{}_{}_{}", session.id_scope, revision.0, index),
            tool_name: name.into(),
            transcript_args: plan
                .as_ref()
                .filter(|_| request.opencode_history)
                .and_then(|p| match &p[index] {
                    CallPayload::Function(args) => Some(digest(args)),
                    _ => None,
                }),
            namespace: namespace.map(str::to_owned),
            slots,
        };
        let calls = match &kind {
            PlanKind::Tools(bindings) => bindings
                .iter()
                .enumerate()
                .map(|(index, binding)| {
                    call(
                        index,
                        &binding.name,
                        binding.namespace.as_deref(),
                        binding.slots.clone(),
                    )
                })
                .collect(),
            PlanKind::BadTool(binding) => {
                vec![call(
                    0,
                    &binding.name,
                    binding.namespace.as_deref(),
                    vec![0],
                )]
            }
            PlanKind::UnknownTool => {
                let Action::UnknownTool { name, .. } = &self.spec.steps[step].action else {
                    unreachable!("unknown tool recipe");
                };
                vec![call(0, name, None, vec![0])]
            }
            PlanKind::Checkpoint | PlanKind::Final => Vec::new(),
        };
        let decision = Arc::new(IssuedDecision {
            revision,
            request_key: key.clone(),
            response_id: response_id(session, revision, history),
            calls,
            recipe: PlanRecipe { step, kind },
        });
        let plan = if let Some(payloads) = plan {
            decision
                .calls
                .iter()
                .zip(payloads)
                .fold(TurnPlan::new(), |plan, (call, payload)| {
                    plan.push(tool_call(call, payload))
                })
        } else {
            let outstanding = (0..decision.calls.len()).collect::<Vec<_>>();
            self.materialize(session, &decision, &outstanding, request.protocol)?
        };
        Ok((decision, plan))
    }

    fn materialize(
        &self,
        session: &Session,
        decision: &IssuedDecision,
        outstanding: &[usize],
        protocol: Protocol,
    ) -> Result<TurnPlan, ScenarioError> {
        use CanonicalAction as Action;
        let step = decision.recipe.step;
        let action = &self.spec.steps[step].action;
        match &decision.recipe.kind {
            PlanKind::Tools(bindings) if !outstanding.is_empty() => {
                self.with_tool_actions(session, step, |actions| {
                    let mut plan = TurnPlan::new();
                    for &index in outstanding {
                        let payload = bindings[index].encode(&session.workspace, actions)?;
                        plan = plan.push(tool_call(&decision.calls[index], payload));
                    }
                    Ok(plan)
                })
            }
            PlanKind::BadTool(binding) if !outstanding.is_empty() => {
                Ok(TurnPlan::new().push(tool_call(
                    &decision.calls[0],
                    binding.encode(self.workload_seed(session, step, 0)),
                )))
            }
            PlanKind::UnknownTool if !outstanding.is_empty() => {
                Ok(TurnPlan::new().push(tool_call(
                    &decision.calls[0],
                    CallPayload::Function(Value::Object(Default::default())),
                )))
            }
            PlanKind::Checkpoint => {
                let Action::TriggerCompaction { mode, proof_marker } = action else {
                    unreachable!("checkpoint recipe");
                };
                let id = checkpoint_id(decision);
                Ok(match mode {
                    CompactionMode::Native => TurnPlan::new().push_compaction(CompactionOutput {
                        encrypted_content: format!("mock:{proof_marker}"),
                        summary: format!("{id} {proof_marker}"),
                        id,
                        signature: None,
                        pause_after_compaction: protocol == Protocol::AnthropicMessages,
                    }),
                    CompactionMode::ContextOverflow {
                        actual_bytes,
                        limit_bytes,
                    } => TurnPlan::http_error(context_overflow_error(
                        protocol,
                        *actual_bytes,
                        *limit_bytes,
                    )),
                    CompactionMode::Prompt => TurnPlan::text(checkpoint_prompt(&id, proof_marker)),
                })
            }
            PlanKind::Final => {
                let Action::FinalAnswer { text, .. } = action else {
                    unreachable!("final recipe");
                };
                Ok(TurnPlan::text(text))
            }
            _ => Ok(TurnPlan::new().finish(FinishReason::Stop)),
        }
    }

    async fn verify_receipts(
        &self,
        session: &Session,
        receipts: &mut [NewReceipt<'_>],
        dsh_history: bool,
    ) -> Result<u64, ScenarioError> {
        let mut verified_outputs = 0;
        for receipt in receipts {
            if dsh_history {
                receipt.pruned = crate::protocol::dsh_pruned_result(receipt.receipt.result)
                    .map(|value| digest(&(&value, receipt.receipt.evidence)));
            }
            verified_outputs += self
                .check_receipt(session, &receipt.decision, receipt.slot, receipt.receipt)
                .await?;
        }

        Ok(verified_outputs)
    }

    async fn check_receipt(
        &self,
        session: &Session,
        decision: &IssuedDecision,
        index: usize,
        receipt: ReceiptInput<'_>,
    ) -> Result<u64, ScenarioError> {
        use CanonicalAction as Action;
        let step = decision.recipe.step;
        let actions = self.actions(step);
        let call = &decision.calls[index];
        let fail = |reason: String| ScenarioError::UnexpectedReceipt {
            call_id: call.call_id.clone(),
            reason,
        };
        let expected = match &self.spec.steps[step].action {
            Action::BadToolCall {
                expect_handling, ..
            }
            | Action::UnknownTool {
                expect_handling, ..
            } => {
                if expect_handling.runner_observation().is_some() {
                    return Err(fail("expected a runner observation".into()));
                }
                ReceiptOutcome::ToolError
            }
            _ => ReceiptOutcome::Success,
        };
        let outcome = match receipt.evidence {
            ReceiptEvidence::Declared(outcome) => outcome,
            ReceiptEvidence::Wire(Some(true)) => ReceiptOutcome::ToolError,
            ReceiptEvidence::Wire(Some(false)) => ReceiptOutcome::Success,
            ReceiptEvidence::Wire(None) => {
                if tool_content_failed(receipt.result, expected == ReceiptOutcome::ToolError) {
                    ReceiptOutcome::ToolError
                } else {
                    ReceiptOutcome::Success
                }
            }
        };
        if outcome != expected {
            return Err(fail(format!("expected {expected:?}, got {outcome:?}")));
        }
        if expected == ReceiptOutcome::ToolError {
            return Ok(0);
        }

        let code_mode = matches!(&decision.recipe.kind, PlanKind::Tools(bindings) if bindings[index].is_code_mode());
        let codex_code = matches!(&decision.recipe.kind, PlanKind::Tools(bindings) if bindings[index].is_codex_code());
        let code_results = if codex_code {
            let parts = receipt
                .result
                .as_array()
                .filter(|p| {
                    p.first()
                        .and_then(|v| v["text"].as_str())
                        .is_some_and(|s| s.starts_with("Script completed\n"))
                })
                .ok_or_else(|| fail("expected completed Codex exec".into()))?;
            let rows = parts
                .get(1)
                .and_then(|v| v["text"].as_str())
                .and_then(|s| {
                    let payload =
                        if s.starts_with("Warning: truncated output (original token count: ") {
                            s.split_once("\n\n")?.1
                        } else {
                            s
                        };
                    serde_json::from_str::<Vec<Value>>(payload.lines().next()?).ok()
                })
                .filter(|rows| rows.len() == call.slots.len())
                .ok_or_else(|| fail("invalid Codex slot receipts".into()))?;
            Some(Cow::Owned(rows))
        } else if code_mode {
            let results = code_results_from(receipt.result, call.slots.len())
                .ok_or_else(|| fail("missing Code Mode results".into()))?;
            if results.len() != call.slots.len() {
                return Err(fail(format!(
                    "expected {} Code Mode results, got {}",
                    call.slots.len(),
                    results.len()
                )));
            }
            Some(results)
        } else {
            None
        };
        let mut verified_outputs = 0;
        for (index, &slot) in call.slots.iter().enumerate() {
            let action = &actions[slot];
            let result = if let Some(results) = &code_results {
                let result = &results[index];
                if result["slot"].as_u64() != Some(slot as u64) || result["result"].is_null() {
                    return Err(fail(format!("slot {slot}: invalid Code Mode result")));
                }
                &result["result"]
            } else {
                receipt.result
            };
            if (code_mode || matches!(receipt.evidence, ReceiptEvidence::Declared(_)))
                && tool_content_failed(result, false)
            {
                return Err(fail(format!("slot {slot}: tool reported failure")));
            }
            if codex_code
                && matches!(action, Action::WriteFile { .. } | Action::EditFile { .. })
                && !result.as_object().is_some_and(|obj| obj.is_empty())
            {
                return Err(fail(format!(
                    "slot {slot}: invalid Codex apply_patch receipt"
                )));
            }
            if codex_code
                && matches!(
                    action,
                    Action::Shell { .. } | Action::LargeOutput { .. } | Action::ReadFile { .. }
                )
                && result["exit_code"].as_i64() != Some(0)
            {
                return Err(fail(format!(
                    "slot {slot}: Codex command did not exit successfully"
                )));
            }
            if code_mode
                && !codex_code
                && matches!(action, Action::Shell { .. } | Action::LargeOutput { .. })
                && result.is_object()
                && (result["value"]["status"] != "completed" || result["value"]["exitCode"] != 0)
            {
                return Err(fail(format!(
                    "slot {slot}: shell did not exit successfully"
                )));
            }
            if let Action::ReadFile { expect_marker, .. } = action
                && !value_contains(result, expect_marker)
            {
                return Err(fail(format!(
                    "slot {slot}: missing read marker {expect_marker:?}"
                )));
            }
            if let Action::LargeOutput { bytes, .. } = action {
                let verified = if codex_code {
                    result["output"].as_str()
                        == Some(format!("{}{bytes}", output::BYTE_MARKER).as_str())
                } else {
                    output::verify(result, &session.workspace, *bytes).await
                };
                if !verified {
                    return Err(fail(format!(
                        "slot {slot}: no evidence of {bytes} bytes of shell stdout"
                    )));
                }
                verified_outputs += 1;
            }
        }
        Ok(verified_outputs)
    }
}

fn result_failed(result: &Value) -> bool {
    result["kind"] == "failed"
        || result["is_error"] == true
        || result["isError"] == true
        || result["handling"] == "tool_error"
        || result["status"] == "error"
        || result["ok"] == false
        || result["state"] == "interrupted"
        || result["error"]
            .as_object()
            .is_some_and(|error| !error.is_empty())
        || result["error"]
            .as_str()
            .is_some_and(|error| !error.trim().is_empty())
        || [
            &result["exit_code"],
            &result["exitCode"],
            &result["value"]["exitCode"],
        ]
        .iter()
        .any(|code| code.as_i64().is_some_and(|exit| exit != 0))
}

fn tool_content_failed(result: &Value, infer_diagnostics: bool) -> bool {
    let text_failed = |text: &str| {
        let text = text.trim();
        if text.starts_with('{')
            && let Ok(parsed) = serde_json::from_str(text)
        {
            return result_failed(&parsed);
        }
        if !infer_diagnostics {
            return false;
        }
        let text = text.to_ascii_lowercase();
        text == "tool is unavailable"
            || text.lines().any(|line| {
                let line = line.trim().strip_prefix("[error] ").unwrap_or(line.trim());
                line.strip_prefix("tool ").is_some_and(|tool| {
                    tool.ends_with(" is not available") || tool.ends_with(" not found")
                }) || line.split_once(':').is_some_and(|(shell, diagnostic)| {
                    matches!(shell, "/bin/bash" | "bash" | "/bin/sh" | "sh")
                        && diagnostic.ends_with(": command not found")
                }) || [
                    "<tool_use_error>",
                    "error:",
                    "error executing tool ",
                    "unknown tool",
                    "unsupported call:",
                    "failed to parse function arguments",
                    "failed to parse tool arguments",
                    "invalid arguments",
                    "invalid tool arguments",
                    "invalid tool input:",
                    "invalid parameters",
                    "tool parameter validation failed",
                    "parameter validation failed",
                    "arguments validation failed",
                    "schema validation failed",
                    "missing required argument",
                    "missing required parameter",
                    "tool failed",
                    "tool execution failed:",
                    "type error:",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix))
            })
    };
    match result {
        Value::String(text) => text_failed(text),
        Value::Array(items) => items.iter().any(|item| {
            matches!(
                item["type"].as_str(),
                Some("text" | "input_text" | "output_text")
            ) && item["text"].as_str().is_some_and(text_failed)
        }),
        _ => result_failed(result),
    }
}

fn code_results_from(result: &Value, expected_count: usize) -> Option<Cow<'_, [Value]>> {
    match result {
        Value::String(text) => {
            let mut lines = text.lines();
            let first = lines.next()?.trim();
            if first.starts_with('{')
                && let Ok(header) = serde_json::from_str::<Value>(first)
            {
                if header["kind"] == "maka.archived_tool_result" {
                    return archived_code_results(&header, expected_count).map(Cow::Owned);
                }
                if header["cell_id"].is_string() {
                    return cell_code_results(&header, lines.next()?, expected_count)
                        .map(Cow::Owned);
                }
            }
            serde_json::from_str::<Vec<Value>>(text)
                .ok()
                .filter(|items| items.iter().all(|item| item.get("slot").is_some()))
                .or_else(|| {
                    text.lines().rev().find_map(|line| {
                        serde_json::from_str::<Vec<Value>>(line.trim())
                            .ok()
                            .filter(|items| {
                                !items.is_empty()
                                    && items.iter().all(|item| item.get("slot").is_some())
                            })
                    })
                })
                .map(Cow::Owned)
        }
        Value::Array(items) if items.iter().all(|item| item.get("slot").is_some()) => {
            Some(Cow::Borrowed(items))
        }
        Value::Array(items) => items
            .iter()
            .find_map(|item| code_results_from(item, expected_count)),
        Value::Object(_) if result["kind"] == "maka.archived_tool_result" => {
            archived_code_results(result, expected_count).map(Cow::Owned)
        }
        Value::Object(_) => code_results_from(result.get("text")?, expected_count),
        _ => None,
    }
}

fn archived_code_results(archive: &Value, expected_count: usize) -> Option<Vec<Value>> {
    let status = &archive["cellStatus"];
    let cell_id = status["cell_id"].as_str()?;
    let mut lines = archive["page"]["content"].as_str()?.lines();
    let header: Value = serde_json::from_str(lines.next()?).ok()?;
    if status["state"] != "completed" || header["cell_id"] != cell_id {
        return None;
    }
    cell_code_results(&header, lines.next()?, expected_count)
}

fn cell_code_results(header: &Value, line: &str, expected_count: usize) -> Option<Vec<Value>> {
    let result = &header["result"];
    let calls = result["toolCalls"].as_array()?;
    if header["state"] != "completed"
        || result["ok"] != true
        || calls.len() != expected_count
        || !calls
            .iter()
            .enumerate()
            .all(|(index, call)| call["index"].as_u64() == Some(index as u64 + 1))
    {
        return None;
    }
    let results: Vec<Value> = serde_json::from_str(line).ok()?;
    results
        .iter()
        .all(|slot| match slot["result"]["kind"].as_str() {
            Some("completed") => slot["result"].get("value").is_some(),
            Some("failed") => true,
            _ => false,
        })
        .then_some(results)
}

fn response_id(session: &Session, revision: Revision, history: Option<u64>) -> String {
    let id = format!("resp_{}_{}", session.id_scope, revision.0);
    match history {
        Some(key) => format!("{id}_{key:016x}"),
        None => id,
    }
}

fn checkpoint_id(decision: &IssuedDecision) -> String {
    format!(
        "cmp_{}",
        decision
            .response_id
            .strip_prefix("resp_")
            .expect("scenario response ID")
    )
}

fn checkpoint_prompt(id: &str, marker: &str) -> String {
    format!("Compact the conversation and preserve {id} {marker}.")
}

fn tool_call(call: &IssuedCall, payload: CallPayload) -> ToolCallSpec {
    let payload = match payload {
        CallPayload::Function(value) => ToolCallPayload::FunctionArgs(value),
        CallPayload::Freeform(text) => ToolCallPayload::FreeformInput(text),
        CallPayload::MalformedJson(text) => ToolCallPayload::MalformedRaw(text),
    };
    let mut spec = ToolCallSpec::with_payload(&call.call_id, &call.tool_name, payload);
    spec.item_id = Some(call.item_id.clone());
    spec.namespace.clone_from(&call.namespace);
    spec
}

fn compact_hex(id: &str) -> String {
    format!("{:08x}", (digest(id) & 0xffff_ffff) as u32)
}

fn large_output_command(pattern: &str, bytes: usize, seed: u64) -> String {
    let pattern = format!("{seed:016x}:{pattern}\n");
    let repetitions_per_block = (4096 / pattern.len()).max(1);
    let block_size = repetitions_per_block * pattern.len();
    let blocks = bytes / block_size;
    let remainder = bytes % block_size;
    let repetitions = remainder / pattern.len();
    let mut tail_bytes = remainder % pattern.len();
    while !pattern.is_char_boundary(tail_bytes) {
        tail_bytes -= 1;
    }
    let tail = format!(
        "{}{}",
        &pattern[..tail_bytes],
        " ".repeat(remainder % pattern.len() - tail_bytes)
    );
    let marker = output::BYTE_MARKER;
    format!(
        r#"BENCH_PATTERN={} BENCH_TAIL={} LC_ALL=C awk 'BEGIN {{ p = ENVIRON["BENCH_PATTERN"]; tail = ENVIRON["BENCH_TAIL"]; for (i = 0; i < {repetitions_per_block}; i++) block = block p; for (i = 0; i < {blocks}; i++) {{ printf "%s", block; written += length(block) }} for (i = 0; i < {repetitions}; i++) {{ printf "%s", p; written += length(p) }} total = written + length(tail); printf "%s\n{marker}%.0f\n", tail, total; printf "{marker}%.0f\n", total > "/dev/stderr" }}'"#,
        shell_quote(&pattern),
        shell_quote(&tail),
    )
}

fn value_contains(value: &Value, marker: &str) -> bool {
    match value {
        Value::String(text) => {
            text.contains(marker)
                || serde_json::from_str::<Value>(text)
                    .ok()
                    .is_some_and(|parsed| value_contains(&parsed, marker))
        }
        Value::Array(values) => values.iter().any(|value| value_contains(value, marker)),
        Value::Object(values) => values.values().any(|value| value_contains(value, marker)),
        _ => false,
    }
}

fn fault_plan(fault: &ScheduledFault, protocol: Protocol, parent: Option<&str>) -> TurnPlan {
    match fault.emit {
        FaultKind::Http429 | FaultKind::Http503 => {
            let mut error = match fault.emit {
                FaultKind::Http429 => rate_limit_error(protocol, None),
                _ => overloaded_error(protocol),
            };
            let ms = fault.retry_after_ms.unwrap_or(80);
            if ms != 0 {
                error.retry_after_ms = Some(ms);
                error.retry_after_secs = Some(ms.div_ceil(1000));
            }
            TurnPlan::http_error(error)
        }
        FaultKind::PayloadTooLarge => TurnPlan::http_error(payload_too_large_error(protocol)),
        FaultKind::PreviousResponseNotFound => TurnPlan::http_error(
            previous_response_not_found_error(protocol, parent.unwrap_or_default()),
        ),
        FaultKind::Eof => TurnPlan::new()
            .push(TurnEvent::StreamStart)
            .push(TurnEvent::TruncateEof),
        FaultKind::Disconnect => TurnPlan::new().push(TurnEvent::DropConnection),
    }
}

fn after_first_call(mut plan: TurnPlan, fault: FaultKind) -> TurnPlan {
    if let Some(index) = plan
        .events
        .iter()
        .position(|event| matches!(event, TurnEvent::ToolCall(_)))
    {
        plan.events.truncate(index + 1);
        plan.events.push(TurnEvent::Flush);
        plan.events.push(match fault {
            FaultKind::Eof => TurnEvent::TruncateEof,
            FaultKind::Disconnect => TurnEvent::DropConnection,
            _ => unreachable!("validated streaming fault"),
        });
    }
    plan
}

#[derive(Clone, Copy)]
struct ReceiptInput<'a> {
    call_id: &'a str,
    result: &'a Value,
    evidence: ReceiptEvidence,
}

#[derive(Clone, Copy, Hash)]
enum ReceiptEvidence {
    Declared(ReceiptOutcome),
    Wire(Option<bool>),
}

#[derive(Clone, Copy)]
struct PreparedReceipt<'a> {
    receipt: ReceiptInput<'a>,
    digest: u64,
}

fn prepare_receipts<'a>(
    receipts: impl IntoIterator<Item = ReceiptInput<'a>>,
) -> Result<Vec<PreparedReceipt<'a>>, ScenarioError> {
    let mut entries = HashMap::new();
    let mut unique = Vec::new();
    for receipt in receipts {
        let digest = digest(&(receipt.result, receipt.evidence));
        if let Some(previous) = entries.insert(receipt.call_id, digest) {
            if previous != digest {
                return Err(ScenarioError::ChangedReceipt(receipt.call_id.into()));
            }
        } else {
            unique.push(PreparedReceipt { receipt, digest });
        }
    }
    Ok(unique)
}

struct NewReceipt<'a> {
    decision: Arc<IssuedDecision>,
    slot: usize,
    receipt: ReceiptInput<'a>,
    digest: u64,
    pruned: Option<u64>,
}

struct Proposal<'a> {
    epoch: u64,
    key: RequestKey,
    next: Next,
    receipts: Vec<NewReceipt<'a>>,
    arguments_rejected: Option<Revision>,
    checkpoint_accepted: bool,
}

enum Next {
    Issue { step: usize, revision: Revision },
    Replay(Revision),
}

struct Committed<'a> {
    decision: Arc<IssuedDecision>,
    outstanding: Vec<usize>,
    attempt: u32,
    fault: Option<&'a ScheduledFault>,
    replayed: bool,
    confirmed_call_ids: Vec<String>,
    rejected_argument_call_id: Option<String>,
    checkpoint_accepted: bool,
}

impl SessionData {
    fn decision(&self, revision: Revision) -> &Arc<IssuedDecision> {
        &self.decisions[revision.0 - 1].decision
    }

    fn outstanding(&self, decision: &IssuedDecision, incoming: &HashSet<&str>) -> Vec<usize> {
        let publication = &self.decisions[decision.revision.0 - 1];
        if publication.runner_observation.is_some() || publication.arguments_rejected {
            return Vec::new();
        }
        decision
            .calls
            .iter()
            .enumerate()
            .filter_map(|(index, call)| {
                (!self.accepted.contains_key(&call.call_id)
                    && !incoming.contains(call.call_id.as_str()))
                .then_some(index)
            })
            .collect()
    }

    fn new_receipts<'a>(
        &self,
        session: &Session,
        receipts: &[PreparedReceipt<'a>],
    ) -> Result<(Revision, Vec<NewReceipt<'a>>), ScenarioError> {
        let mut parent = Revision::default();
        let mut new_receipts = Vec::new();
        for &PreparedReceipt { receipt, digest } in receipts {
            let id = receipt.call_id;
            let Some(&(revision, slot)) = self.by_call.get(id) else {
                if let Some(scope) = call_scope(id)
                    && scope != session.id_scope
                {
                    return Err(ScenarioError::ForeignCall(id.into()));
                }
                return Err(ScenarioError::UnknownCall(id.into()));
            };
            parent = parent.max(revision);
            if let Some(&(existing, pruned)) = self.accepted.get(id) {
                if existing != digest && pruned != Some(digest) {
                    return Err(ScenarioError::ChangedReceipt(id.into()));
                }
            } else {
                if self.decisions[revision.0 - 1].arguments_rejected {
                    return Err(ScenarioError::UnexpectedReceipt {
                        call_id: id.into(),
                        reason: "client previously rejected this call before execution".into(),
                    });
                }
                new_receipts.push(NewReceipt {
                    decision: Arc::clone(self.decision(revision)),
                    slot,
                    receipt,
                    digest,
                    pruned: None,
                });
            }
        }

        Ok((parent, new_receipts))
    }

    fn propose<'a>(
        &self,
        session: &Session,
        steps: &[ScenarioStep],
        request: &ScenarioRequest<'_>,
        receipts: &[PreparedReceipt<'a>],
        turn_boundary_key: u64,
        constraint_digest: u64,
    ) -> Result<Proposal<'a>, ScenarioError> {
        let mut parent = request
            .parent_response_id
            .map(|id| {
                self.by_response
                    .get(id)
                    .copied()
                    .ok_or_else(|| ScenarioError::UnknownParent(id.into()))
            })
            .transpose()?
            .unwrap_or_default();

        let (receipt_parent, new_receipts) = self.new_receipts(session, receipts)?;
        if request.parent_response_id.is_none() {
            parent = receipt_parent;
        }
        let incoming = new_receipts.iter().map(|r| r.receipt.call_id).collect();
        let mut checkpoint_accepted = false;
        if let Some(checkpoint) = request.checkpoint {
            let (revision, marker, mode) = self
                .checkpoints
                .get(checkpoint.checkpoint_id)
                .ok_or(ScenarioError::InvalidCheckpoint)?;
            let accepts_kind = CheckpointEvidenceKind::from(*mode) == checkpoint.kind
                || (matches!(mode, CompactionMode::ContextOverflow { .. })
                    && checkpoint.kind == CheckpointEvidenceKind::NativeCompaction);
            if marker != checkpoint.proof_marker || !accepts_kind {
                return Err(ScenarioError::InvalidCheckpoint);
            }
            if request.parent_response_id.is_none() {
                parent = parent.max(*revision);
            }
            checkpoint_accepted = matches!(&self.state,
                ScenarioSessionState::AwaitingCheckpoint(pending) if pending.revision == *revision);
        }

        let arguments_rejected = match &self.state {
            ScenarioSessionState::AwaitingReceipts(batch) if new_receipts.is_empty() => {
                let publication = &self.decisions[batch.revision.0 - 1];
                let decision = &publication.decision;
                (matches!(decision.recipe.kind, PlanKind::BadTool(_))
                    && publication.pending_fault.is_none()
                    && (request.parent_response_id.is_none() || parent == batch.revision)
                    && request.argument_rejection == Some(decision.calls[0].tool_name.as_str()))
                .then_some(batch.revision)
            }
            _ => None,
        };

        let pending_call_ids_digest = if parent == Revision::default() {
            digest(&Vec::<&str>::new())
        } else {
            let decision = self.decision(parent);
            digest(
                &self
                    .outstanding(decision, &incoming)
                    .iter()
                    .map(|&index| decision.calls[index].call_id.as_str())
                    .collect::<Vec<_>>(),
            )
        };
        let key = RequestKey {
            parent_revision: parent,
            turn_boundary_key,
            pending_call_ids_digest,
            constraint_digest,
        };

        let issue = |step| Next::Issue {
            step,
            revision: Revision(self.decisions.len() + 1),
        };
        let replay = |current| Next::Replay(self.by_request.get(&key).copied().unwrap_or(current));
        let next = match &self.state {
            ScenarioSessionState::AwaitingInput => issue(self.step),
            ScenarioSessionState::AwaitingReceipts(batch)
                if arguments_rejected.is_some() || batch.outstanding == new_receipts.len() =>
            {
                issue(self.step + 1)
            }
            ScenarioSessionState::AwaitingReceipts(batch) if !new_receipts.is_empty() => {
                Next::Replay(batch.revision)
            }
            ScenarioSessionState::AwaitingReceipts(batch) => replay(batch.revision),
            ScenarioSessionState::AwaitingRunnerObservation { revision, .. } => replay(*revision),
            ScenarioSessionState::AwaitingCheckpoint(_) if checkpoint_accepted => {
                issue(self.step + 1)
            }
            ScenarioSessionState::AwaitingCheckpoint(checkpoint) => replay(checkpoint.revision),
            ScenarioSessionState::FinalIssued(_)
                if next_user_message_arrived(&steps[self.step].action, request, receipts) =>
            {
                issue(self.step + 1)
            }
            ScenarioSessionState::FinalIssued(final_receipt) => replay(final_receipt.revision),
            ScenarioSessionState::Verified(_) => replay(Revision(self.decisions.len())),
            ScenarioSessionState::RunnerTerminated { .. } => {
                return Err(ScenarioError::RunnerTerminated);
            }
        };

        Ok(Proposal {
            epoch: self.epoch,
            key,
            next,
            receipts: new_receipts,
            arguments_rejected,
            checkpoint_accepted,
        })
    }

    fn accept_progress(&mut self, proposal: Proposal<'_>, verified_outputs: u64) {
        if proposal.receipts.is_empty()
            && !proposal.checkpoint_accepted
            && proposal.arguments_rejected.is_none()
        {
            return;
        }
        let Next::Issue { step, .. } = proposal.next else {
            unreachable!("only new issuance can fail to bind");
        };
        self.accept_receipts(
            proposal.receipts,
            proposal.arguments_rejected,
            verified_outputs,
        );
        self.step = step;
        self.epoch += 1;
        self.state = ScenarioSessionState::AwaitingInput;
    }

    fn accept_receipts(
        &mut self,
        receipts: Vec<NewReceipt<'_>>,
        arguments_rejected: Option<Revision>,
        verified_outputs: u64,
    ) {
        self.audit.large_output_verified += verified_outputs;
        if let Some(revision) = arguments_rejected {
            self.decisions[revision.0 - 1].arguments_rejected = true;
            self.audit.tool_error_recoveries += 1;
        }
        for receipt in receipts {
            if matches!(
                receipt.decision.recipe.kind,
                PlanKind::BadTool(_) | PlanKind::UnknownTool
            ) {
                self.audit.tool_error_recoveries += 1;
            }
            self.accepted.insert(
                receipt.receipt.call_id.into(),
                (receipt.digest, receipt.pruned),
            );
        }
    }

    fn commit<'a>(
        &mut self,
        proposal: Proposal<'_>,
        decision: Option<Arc<IssuedDecision>>,
        engine: &'a ScenarioEngine,
        verified_outputs: u64,
    ) -> Committed<'a> {
        let Proposal {
            key,
            next,
            receipts,
            arguments_rejected,
            checkpoint_accepted,
            ..
        } = proposal;
        let has_progress =
            !receipts.is_empty() || checkpoint_accepted || arguments_rejected.is_some();
        let constraint_digest = key.constraint_digest;
        let rejected_argument_call_id =
            arguments_rejected.map(|revision| self.decision(revision).calls[0].call_id.clone());
        let confirmed_call_ids = receipts
            .iter()
            .map(|receipt| receipt.receipt.call_id.to_owned())
            .chain(rejected_argument_call_id.iter().cloned())
            .collect();
        self.accept_receipts(receipts, arguments_rejected, verified_outputs);

        let (revision, replayed) = match next {
            Next::Issue { step, revision } => {
                let decision = decision.expect("prepared issuance");
                self.step = step;
                self.by_request.insert(key, revision);
                self.by_response
                    .insert(decision.response_id.clone(), revision);
                self.by_call.extend(
                    decision
                        .calls
                        .iter()
                        .enumerate()
                        .map(|(slot, call)| (call.call_id.clone(), (revision, slot))),
                );
                self.state = match &engine.spec.steps[step].action {
                    CanonicalAction::TriggerCompaction { mode, proof_marker } => {
                        let checkpoint_id = checkpoint_id(&decision);
                        let evidence_kind = (*mode).into();
                        self.checkpoints.insert(
                            checkpoint_id.clone(),
                            (revision, proof_marker.clone(), *mode),
                        );
                        ScenarioSessionState::AwaitingCheckpoint(PendingCheckpoint {
                            revision,
                            checkpoint_id,
                            proof_marker: proof_marker.clone(),
                            evidence_kind,
                        })
                    }
                    CanonicalAction::FinalAnswer { .. } => {
                        ScenarioSessionState::FinalIssued(FinalReceipt {
                            revision,
                            response_id: decision.response_id.clone(),
                        })
                    }
                    CanonicalAction::BadToolCall {
                        expect_handling, ..
                    }
                    | CanonicalAction::UnknownTool {
                        expect_handling, ..
                    } if let Some(kind) = expect_handling.runner_observation() => {
                        ScenarioSessionState::AwaitingRunnerObservation { revision, kind }
                    }
                    _ => ScenarioSessionState::AwaitingReceipts(PendingBatch {
                        revision,
                        outstanding: decision.calls.len(),
                    }),
                };
                self.decisions.push(Publication {
                    cell: None,
                    decision,
                    attempt: 0,
                    runner_observation: None,
                    arguments_rejected: false,
                    pending_fault: None,
                });
                (revision, false)
            }
            Next::Replay(revision) => (revision, true),
        };

        let decision = Arc::clone(self.decision(revision));
        let outstanding = self.outstanding(&decision, &HashSet::new());
        if let ScenarioSessionState::AwaitingReceipts(batch) = &mut self.state
            && batch.revision == revision
        {
            batch.outstanding = outstanding.len();
        }

        // Replaying an older boundary must never re-inject faults into a later step.
        let same_constraints = constraint_digest == decision.request_key.constraint_digest;
        let allow_fault = same_constraints
            && decision.recipe.step == self.step
            && !matches!(self.state, ScenarioSessionState::Verified(_));
        let publication = &mut self.decisions[revision.0 - 1];
        if same_constraints {
            publication.attempt = publication.attempt.saturating_add(1);
        }
        let fault = allow_fault
            .then(|| engine.scheduled_fault(decision.recipe.step, publication.attempt))
            .flatten()
            .filter(|fault| fault.at == FaultBoundary::BeforeHeaders || !outstanding.is_empty());
        let previous_fault = publication.pending_fault;
        if decision.recipe.step == self.step {
            if matches!(
                previous_fault,
                Some(
                    FaultKind::Http429
                        | FaultKind::Http503
                        | FaultKind::Eof
                        | FaultKind::Disconnect
                )
            ) {
                self.audit.transport_retries += 1;
            }
            publication.pending_fault = fault.map(|fault| fault.emit);
        }
        if !replayed || has_progress || previous_fault.is_some() || fault.is_some() {
            self.epoch += 1;
        }
        Committed {
            decision,
            outstanding,
            attempt: publication.attempt,
            fault,
            replayed,
            confirmed_call_ids,
            rejected_argument_call_id,
            checkpoint_accepted,
        }
    }
}

/// The next user message continues this conversation only when the request still
/// carries its earlier tool results or response chain. A new conversation that repeats
/// the text has lost the history the benchmark is meant to measure.
fn next_user_message_arrived(
    action: &CanonicalAction,
    request: &ScenarioRequest<'_>,
    receipts: &[PreparedReceipt<'_>],
) -> bool {
    let CanonicalAction::FinalAnswer {
        then_user_message: Some(text),
        ..
    } = action
    else {
        return false;
    };
    (!receipts.is_empty() || request.parent_response_id.is_some())
        && request.messages.iter().any(|message| {
            message.kind == NormalizedMessageKind::Message
                && message.role == NormalizedRole::User
                && message.text.contains(text.as_str())
        })
}

fn call_scope(id: &str) -> Option<&str> {
    let (prefix, slot) = id.strip_prefix("call_")?.rsplit_once('_')?;
    let (scope, revision) = prefix.rsplit_once('_')?;
    let (owner, generation) = scope.rsplit_once('_')?;
    let (run, session) = owner.split_once('_')?;
    let is_hex = |part: &str| {
        !part.is_empty()
            && part.len().is_multiple_of(2)
            && part.bytes().all(|b| b.is_ascii_hexdigit())
    };
    (is_hex(run)
        && is_hex(session)
        && u64::from_str_radix(generation, 16).is_ok()
        && revision.parse::<usize>().is_ok()
        && slot.parse::<usize>().is_ok())
    .then_some(scope)
}

impl ScenarioEngine {
    pub(crate) fn session_audit(&self, session_id: &str) -> Option<ScenarioAudit> {
        let session = self.session(session_id).ok()?;
        Some(session.inner.lock().unwrap().audit)
    }

    pub(crate) fn client_summary_delivered(&self, session_id: &str, id: String) {
        if let Ok(session) = self.session(session_id) {
            session.inner.lock().unwrap().delivered_summary = Some(id);
        }
    }

    pub(crate) fn compaction_output(
        &self,
        session_id: &str,
    ) -> Option<(Revision, CompactionOutput)> {
        let session = self.session(session_id).ok()?;
        let data = session.inner.lock().unwrap();
        let ScenarioSessionState::AwaitingCheckpoint(checkpoint) = &data.state else {
            return None;
        };
        Some((
            checkpoint.revision,
            CompactionOutput {
                id: checkpoint.checkpoint_id.clone(),
                encrypted_content: format!("mock:{}", checkpoint.proof_marker),
                summary: format!("{} {}", checkpoint.checkpoint_id, checkpoint.proof_marker),
                signature: None,
                pause_after_compaction: true,
            },
        ))
    }

    /// Use an identity already resolved by the caller's routing layer.
    pub async fn evaluate_normalized(
        &self,
        session_id: &str,
        request: &NormalizedRequest,
    ) -> Result<ScenarioEvaluation, ScenarioError> {
        let session = self.session(session_id)?;
        self.evaluate_wire(&session, request, request.previous_response_id.as_deref())
            .await
    }

    pub(crate) async fn evaluate_with_parent_revision(
        &self,
        session_id: &str,
        request: &NormalizedRequest,
        revision: Revision,
    ) -> Result<ScenarioEvaluation, ScenarioError> {
        let session = self.session(session_id)?;
        let decision = if let Some(index) = revision.0.checked_sub(1) {
            let data = session.inner.lock().unwrap();
            Some(Arc::clone(
                &data
                    .decisions
                    .get(index)
                    .ok_or_else(|| {
                        ScenarioError::UnknownParent(
                            request.previous_response_id.clone().unwrap_or_default(),
                        )
                    })?
                    .decision,
            ))
        } else {
            None
        };
        self.evaluate_wire(
            &session,
            request,
            decision
                .as_deref()
                .map(|decision| decision.response_id.as_str()),
        )
        .await
    }

    fn observe_code_cell<'a>(
        &self,
        session: &Session,
        catalog: Option<&ToolCatalog>,
        receipts: &mut Vec<ReceiptInput<'a>>,
        history: Option<u64>,
    ) -> Result<Option<ScenarioEvaluation>, ScenarioError> {
        enum RunningCell<'b> {
            Codex(&'b str),
            Maka(String),
        }

        fn running_codex_cell(result: &Value) -> Option<&str> {
            let head = result
                .as_str()
                .or_else(|| result.as_array()?.first()?["text"].as_str())?
                .lines()
                .next()?;
            head.strip_prefix("Script running with cell ID ")
                .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        }

        fn running_maka_header(value: &Value) -> Option<String> {
            if value["kind"] == "maka.archived_tool_result" {
                let status = &value["cellStatus"];
                return (status["state"] == "running")
                    .then(|| status["cell_id"].as_str())
                    .flatten()
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
            }
            (value["state"] == "running")
                .then(|| value["cell_id"].as_str())
                .flatten()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
        }

        fn running_maka_cell(result: &Value) -> Option<String> {
            match result {
                Value::String(text) => {
                    let first = text.lines().next()?.trim();
                    if !first.starts_with('{') {
                        return None;
                    }
                    let header: Value = serde_json::from_str(first).ok()?;
                    running_maka_header(&header)
                }
                Value::Array(items) => {
                    let first = items.first()?;
                    matches!(
                        first["type"].as_str(),
                        Some("text" | "input_text" | "output_text")
                    )
                    .then(|| first.get("text"))
                    .flatten()
                    .and_then(running_maka_cell)
                }
                Value::Object(_) => running_maka_header(result).or_else(|| {
                    matches!(
                        result["type"].as_str(),
                        Some("text" | "input_text" | "output_text")
                    )
                    .then(|| result.get("text"))
                    .flatten()
                    .and_then(running_maka_cell)
                }),
                _ => None,
            }
        }

        let mut data = session.inner.lock().unwrap();
        let mut next_poll = None;
        let mut kept = 0;
        for idx in 0..receipts.len() {
            let mut receipt = receipts[idx];
            let alias = receipt
                .call_id
                .strip_prefix("wait_")
                .and_then(|id| id.split_once('_'));
            let cell = running_codex_cell(receipt.result)
                .map(RunningCell::Codex)
                .or_else(|| running_maka_cell(receipt.result).map(RunningCell::Maka));
            if alias.is_some() || cell.is_some() {
                let origin = alias.map_or(receipt.call_id, |(_, origin)| origin);
                let &(revision, slot) = data
                    .by_call
                    .get(origin)
                    .ok_or_else(|| ScenarioError::UnknownCall(origin.into()))?;
                let current = matches!(&data.state,ScenarioSessionState::AwaitingReceipts(batch) if batch.revision==revision);
                let publication = &mut data.decisions[revision.0 - 1];
                let fail = || ScenarioError::UnexpectedReceipt {
                    call_id: receipt.call_id.into(),
                    reason: "invalid Code Mode cell observation".into(),
                };
                let PlanKind::Tools(bindings) = &publication.decision.recipe.kind else {
                    return Err(fail());
                };
                let binding = &bindings[slot];
                if !binding.is_code_mode() {
                    return Err(fail());
                }
                if let Some(ref running) = cell {
                    let dialect_ok = match running {
                        RunningCell::Codex(_) => binding.is_codex_code(),
                        RunningCell::Maka(_) => !binding.is_codex_code(),
                    };
                    if !dialect_ok {
                        return Err(fail());
                    }
                }
                let poll = if let Some((serial, _)) = alias {
                    serial
                        .parse::<u32>()
                        .ok()
                        .filter(|n| {
                            *n > 0 && publication.cell.as_ref().is_some_and(|c| *n <= c.polls)
                        })
                        .ok_or_else(fail)?
                } else {
                    0
                };
                if let Some(running) = cell {
                    let id = match &running {
                        RunningCell::Codex(id) => *id,
                        RunningCell::Maka(id) => id.as_str(),
                    };
                    let tracked = publication.cell.get_or_insert_with(|| CellObservation {
                        id: id.into(),
                        polls: 0,
                    });
                    if tracked.id != id {
                        return Err(fail());
                    }
                    if current {
                        let next = poll.checked_add(1).ok_or_else(fail)?;
                        next_poll =
                            Some(next_poll.map_or(next, |existing: u32| existing.max(next)));
                    }
                    continue;
                }
                receipt.call_id = origin;
            }
            receipts[kept] = receipt;
            kept += 1;
        }
        receipts.truncate(kept);
        let Some(catalog) = catalog else {
            return Ok(None); // A compact request observes receipts but cannot issue a wait call.
        };
        let ScenarioSessionState::AwaitingReceipts(batch) = &data.state else {
            return Ok(None);
        };
        let revision = batch.revision;
        let publication = &mut data.decisions[revision.0 - 1];
        let Some(tracked) = &mut publication.cell else {
            return Ok(None);
        };
        let origin = &publication.decision.calls[0].call_id;
        if receipts.iter().any(|r| r.call_id == origin) {
            return Ok(None);
        }
        let serial = next_poll.unwrap_or(tracked.polls).max(tracked.polls).max(1);
        let args = serde_json::json!({"cell_id":tracked.id,"yield_time_ms":30000});
        catalog.validate_wait(&self.validators, &args)?;
        tracked.polls = serial;
        let call_id = format!("wait_{serial}_{origin}");
        let response_id = match history {
            Some(key) => format!("resp_{call_id}_{key:016x}"),
            None => format!("resp_{call_id}"),
        };
        let mut plan = TurnPlan::new().push_tool_call(call_id, "wait", args);
        plan.response_id = Some(response_id.clone());
        let decision = Arc::clone(&publication.decision);
        let attempt = publication.attempt;
        data.by_response.insert(response_id, revision);
        self.configure_streaming(&mut plan);
        Ok(Some(ScenarioEvaluation {
            decision,
            attempt,
            replayed: false,
            confirmed_call_ids: vec![],
            rejected_argument_call_id: None,
            adopted_checkpoint_id: None,
            fault: None,
            plan,
        }))
    }

    // OpenCode replaces the structured tail with a transcript at adoption. Only reconcile
    // its last complete result if name + arguments identify exactly one issued call.
    fn opencode_tail_receipt(
        &self,
        session: &Session,
        text: &str,
    ) -> Result<Option<(String, Value)>, ScenarioError> {
        let data = session.inner.lock().unwrap();
        let ScenarioSessionState::AwaitingReceipts(batch) = &data.state else {
            return Ok(None);
        };
        let decision = data.decision(batch.revision);
        let [call] = decision.calls.as_slice() else {
            return Err(ScenarioError::InvalidCheckpoint);
        };
        let fail = || ScenarioError::UnexpectedReceipt {
            call_id: call.call_id.clone(),
            reason: "checkpoint lacks an unambiguous tool receipt; refusing to replay".into(),
        };
        let (summary, recent) = text.rsplit_once("\n<recent-context>\n").ok_or_else(fail)?;
        let id = data.delivered_summary.as_ref().ok_or_else(fail)?;
        if !summary.contains(&format!("- {id}: Continue the benchmark task.")) {
            return Err(fail());
        }
        let recent = recent
            .trim_end()
            .strip_suffix("</recent-context>\n</conversation-checkpoint>")
            .ok_or_else(fail)?;
        let (_, entry) = recent
            .rsplit_once("[Assistant tool call]: ")
            .ok_or_else(fail)?;
        let (invocation, result) = entry
            .trim_end()
            .split_once("\n[Tool result]: ")
            .ok_or_else(fail)?;
        let (name, args) = invocation
            .strip_suffix(')')
            .and_then(|s| s.split_once('('))
            .ok_or_else(fail)?;
        let args: Value = serde_json::from_str(args).map_err(|_| fail())?;
        let signature = Some(digest(&args));
        if name != call.tool_name
            || call.transcript_args != signature
            || data
                .decisions
                .iter()
                .flat_map(|p| &p.decision.calls)
                .filter(|c| c.tool_name == name && c.transcript_args == signature)
                .count()
                != 1
            || result.trim().is_empty()
            || tool_content_failed(&Value::String(result.into()), true)
        {
            return Err(fail());
        }
        Ok(Some((call.call_id.clone(), Value::String(result.into()))))
    }

    pub(crate) async fn observe_compact_receipts(
        &self,
        request: &NormalizedRequest,
    ) -> Result<Vec<String>, ScenarioError> {
        let session = self.session(&request.session_key)?;
        let (mut receipts, _) = wire_evidence(request)?;
        if receipts.is_empty() {
            return Ok(vec![]);
        }
        if supports_code_cell_wait(request.registered_harness.as_deref()) {
            self.observe_code_cell(&session, None, &mut receipts, None)?;
        }
        let receipts = prepare_receipts(receipts)?;
        loop {
            let (epoch, mut new) = {
                let data = session.inner.lock().unwrap();
                let (_, new) = data.new_receipts(&session, &receipts)?;
                (data.epoch, new)
            };
            if new.is_empty() {
                return Ok(vec![]);
            }
            let verified = self.verify_receipts(&session, &mut new, false).await?;
            let mut data = session.inner.lock().unwrap();
            if data.epoch != epoch {
                continue;
            }
            let ids: Vec<_> = new.iter().map(|r| r.receipt.call_id.to_owned()).collect();
            let ScenarioSessionState::AwaitingReceipts(batch) = &mut data.state else {
                return Err(ScenarioError::UnexpectedReceipt {
                    call_id: ids[0].clone(),
                    reason: "no outstanding tool batch".into(),
                });
            };
            if new.iter().any(|r| r.decision.revision != batch.revision) {
                return Err(ScenarioError::UnexpectedReceipt {
                    call_id: ids[0].clone(),
                    reason: "receipt is not for the outstanding tool batch".into(),
                });
            }
            batch.outstanding -= new.len();
            if batch.outstanding == 0 {
                data.step += 1;
                data.state = ScenarioSessionState::AwaitingInput;
            }
            data.accept_receipts(new, None, verified);
            data.epoch += 1;
            return Ok(ids);
        }
    }

    async fn evaluate_wire(
        &self,
        session: &Session,
        request: &NormalizedRequest,
        parent: Option<&str>,
    ) -> Result<ScenarioEvaluation, ScenarioError> {
        // A scenario revision identifies the decision, not the Responses history that carried it.
        let history = request
            .protocol
            .is_responses()
            .then(|| digest(&(&request.previous_response_id, &request.raw_body["input"])));
        let catalog = ToolCatalog::from_request(request);
        let mut input = ScenarioRequest::new(&catalog, request.protocol);
        let (mut receipts, checkpoint) = wire_evidence(request)?;
        if supports_code_cell_wait(request.registered_harness.as_deref())
            && let Some(wait) =
                self.observe_code_cell(session, Some(&catalog), &mut receipts, history)?
        {
            return Ok(wait);
        }
        input.opencode_history = request.harness_is("opencode");
        let projected;
        if input.opencode_history
            && receipts.is_empty()
            && let Some(text) = request
                .messages
                .last()
                .filter(|m| m.role == NormalizedRole::User)
                .map(|m| m.text.as_str())
            && text.starts_with("<conversation-checkpoint>")
        {
            projected = self.opencode_tail_receipt(session, text)?;
            if let Some((id, result)) = &projected {
                receipts.push(ReceiptInput {
                    call_id: id,
                    result,
                    evidence: ReceiptEvidence::Wire(None),
                });
            }
        }
        let pending_summary = {
            let data = session.inner.lock().unwrap();
            match &data.state {
                ScenarioSessionState::AwaitingCheckpoint(pending)
                    if pending.evidence_kind == CheckpointEvidenceKind::ClientSummary =>
                {
                    Some(pending.clone())
                }
                _ => None,
            }
        };
        input.checkpoint = pending_summary
            .as_ref()
            .and_then(|pending| client_summary_receipt(request, pending))
            .or(checkpoint);
        input.dsh_history = request.harness_is("dsh");
        input.parent_response_id = parent;
        input.messages = &request.messages;
        input.turn_boundary = request
            .headers
            .get("x-maka-bench-turn")
            .map(String::as_str)
            .or_else(|| {
                request
                    .messages
                    .iter()
                    .rev()
                    .find(|msg| msg.role == NormalizedRole::User)
                    .map(|msg| msg.text.as_str())
            });
        input.tool_choice = request.options.tool_choice.as_ref().unwrap_or(&Value::Null);
        input.allow_parallel_tools = request.options.parallel_tool_calls.unwrap_or(true);
        input.native_compaction =
            request.protocol.is_responses() || request.anthropic_compaction_enabled;
        input.argument_rejection = request
            .system_text
            .as_deref()
            .and_then(argument_rejection)
            .or_else(|| {
                request
                    .messages
                    .last()
                    .filter(|message| {
                        message.kind == NormalizedMessageKind::Message
                            && message.role == NormalizedRole::User
                    })
                    .and_then(|message| argument_rejection(&message.text))
            });
        self.evaluate(session, input, receipts, history).await
    }
}

fn argument_rejection(text: &str) -> Option<&str> {
    // Kimi's temporary correction message (not a tool execution receipt).
    let text = text.trim_end();
    let text = text.strip_suffix("</system>").unwrap_or(text).trim_end();
    let start = text.rfind("Tool call \"")?;
    let text = &text[start + "Tool call \"".len()..];
    let (name, diagnostic) =
        text.split_once("\" was not executed because its arguments were invalid: ")?;
    let diagnostic = diagnostic.strip_suffix(" Generate a new tool call with valid arguments.")?;
    (!diagnostic.trim().is_empty()).then_some(name)
}

fn client_summary_receipt<'a>(
    request: &NormalizedRequest,
    pending: &'a PendingCheckpoint,
) -> Option<CheckpointReceipt<'a>> {
    let prompt = checkpoint_prompt(&pending.checkpoint_id, &pending.proof_marker);
    let texts = request.system_text.iter().chain(
        request
            .messages
            .iter()
            .filter(|message| {
                message.kind == NormalizedMessageKind::Message
                    && message.role != NormalizedRole::Tool
            })
            .map(|message| &message.text),
    );
    let has_token = |text: &str, token: &str| {
        let continues = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        let has_start_boundary = token.starts_with(continues);
        let has_end_boundary = token.ends_with(continues);
        text.match_indices(token).any(|(start, matched)| {
            (!has_start_boundary || !text[..start].ends_with(continues))
                && (!has_end_boundary || !text[start + matched.len()..].starts_with(continues))
        })
    };
    // A retained copy of the assistant's compaction instruction is not a returned summary.
    texts
        .flat_map(|text| text.split(prompt.as_str()))
        .any(|text| {
            has_token(text, &pending.checkpoint_id) && has_token(text, &pending.proof_marker)
        })
        .then_some(CheckpointReceipt {
            checkpoint_id: &pending.checkpoint_id,
            proof_marker: &pending.proof_marker,
            kind: CheckpointEvidenceKind::ClientSummary,
        })
}

type WireEvidence<'a> = (Vec<ReceiptInput<'a>>, Option<CheckpointReceipt<'a>>);

fn supports_code_cell_wait(harness: Option<&str>) -> bool {
    harness.is_some_and(|h| {
        h.starts_with("codex-app-server-codemode-")
            || ["maka-codemode", "maka-host-codemode", "maka-acp-codemode"]
                .iter()
                .any(|family| {
                    h == *family
                        || h.strip_prefix(family)
                            .is_some_and(|suffix| suffix.starts_with('-'))
                })
    })
}

fn wire_evidence<'a>(request: &'a NormalizedRequest) -> Result<WireEvidence<'a>, ScenarioError> {
    let mut receipts = Vec::new();
    let mut checkpoint = None;
    let items = |key: &str| request.raw_body[key].as_array().into_iter().flatten();
    let mut receipt = |id: &'a Value, result: &'a Value, is_error: &Value| {
        let id = id
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| ScenarioError::UnknownCall(String::new()))?;
        receipts.push(ReceiptInput {
            call_id: id,
            result,
            evidence: ReceiptEvidence::Wire(is_error.as_bool()),
        });
        Ok::<_, ScenarioError>(())
    };
    match request.protocol {
        Protocol::AnthropicMessages => {
            for block in items("messages")
                .flat_map(|message| message["content"].as_array().into_iter().flatten())
            {
                match block["type"].as_str() {
                    Some("tool_result") => {
                        receipt(&block["tool_use_id"], &block["content"], &block["is_error"])?
                    }
                    Some("compaction") => {
                        if let Some((id, marker)) =
                            block["content"].as_str().and_then(|s| s.split_once(' '))
                            && id.starts_with("cmp_")
                        {
                            checkpoint = Some(CheckpointReceipt {
                                checkpoint_id: id,
                                proof_marker: marker,
                                kind: CheckpointEvidenceKind::NativeCompaction,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        Protocol::OpenaiChatCompletions => {
            for item in items("messages").filter(|item| item["role"] == "tool") {
                receipt(&item["tool_call_id"], &item["content"], &item["is_error"])?;
            }
        }
        Protocol::OpenaiResponsesHttp | Protocol::OpenaiResponsesWs => {
            for item in items("input") {
                match item["type"].as_str() {
                    Some("function_call_output" | "custom_tool_call_output") => {
                        receipt(&item["call_id"], &item["output"], &item["is_error"])?;
                    }
                    Some("compaction") => {
                        if let (Some(id), Some(marker)) = (
                            item["id"].as_str(),
                            item["encrypted_content"]
                                .as_str()
                                .and_then(|s| s.strip_prefix("mock:")),
                        ) {
                            if marker == id
                                && id
                                    .strip_prefix("cmp_")
                                    .is_some_and(|n| n.parse::<u64>().is_ok())
                            {
                                continue; // Unscheduled mock checkpoint, not proof of a scenario step.
                            }
                            checkpoint = Some(CheckpointReceipt {
                                checkpoint_id: id,
                                proof_marker: marker,
                                kind: CheckpointEvidenceKind::NativeCompaction,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Ok((receipts, checkpoint))
}

impl TurnHandler for ScenarioEngine {
    fn handle<'a>(
        &'a self,
        request: &'a NormalizedRequest,
        _: &'a TurnContext,
    ) -> HandlerFuture<'a> {
        Box::pin(async move {
            let route =
                crate::routing::parse_route("POST", &request.path, None, false, &BTreeMap::new());
            let session_id = if let Some(scope) = route.scope.as_ref() {
                if scope.run_id.0 != self.run_id {
                    return None;
                }
                scope.session_id.0.as_str()
            } else {
                request
                    .headers
                    .get("x-maka-bench-session")
                    .unwrap_or(&request.session_key)
            };
            let session = self.session(session_id).ok()?;
            let plan = match self
                .evaluate_wire(&session, request, request.previous_response_id.as_deref())
                .await
            {
                Ok(evaluation) => evaluation.plan,
                Err(error) => {
                    tracing::warn!(session_id, %error, "scenario request rejected");
                    match error {
                        ScenarioError::UnknownParent(id) => TurnPlan::http_error(
                            previous_response_not_found_error(request.protocol, &id),
                        ),
                        _ => TurnPlan::http_error(HttpErrorSpec::new(
                            400,
                            "invalid_request_error",
                            error.to_string(),
                        )),
                    }
                }
            };
            Some(TurnDecision::Plan(plan))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Transport, normalize_request};
    use serde_json::json;

    fn spec() -> ScenarioSpec {
        ScenarioSpec::new("files", 73, "files-v1", BenchmarkTrack::Native)
            .with_fixture(
                "a",
                FixtureDef::File {
                    path: "a.txt".into(),
                    content: "alpha\n".into(),
                },
            )
            .with_fixture(
                "b",
                FixtureDef::File {
                    path: "b.txt".into(),
                    content: "beta\n".into(),
                },
            )
    }

    fn read(path: &str, marker: &str) -> CanonicalAction {
        CanonicalAction::ReadFile {
            path: path.into(),
            expect_marker: marker.into(),
        }
    }

    fn final_answer() -> CanonicalAction {
        CanonicalAction::FinalAnswer {
            text: "proof: files complete".into(),
            expect_markers: vec!["files complete".into()],
            then_user_message: None,
        }
    }

    fn engine(spec: ScenarioSpec) -> ScenarioEngine {
        let engine = ScenarioEngine::new(spec, "run-a").unwrap();
        engine
            .register_session("session-a", "lane-1", "/bench/work")
            .unwrap();
        engine
    }

    fn read_decl() -> Value {
        json!({"type": "function", "name": "Read", "parameters": {
            "type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"],
            "additionalProperties": false
        }})
    }

    fn normalize(protocol: Protocol, transport: Transport, body: Value) -> NormalizedRequest {
        normalize_request(
            0,
            protocol,
            transport,
            "/v1/responses".into(),
            BTreeMap::from([("x-maka-session-id".into(), "session-a".into())]),
            Default::default(),
            body,
        )
    }

    #[tokio::test]
    async fn codex_yielded_cell_is_observed_not_executed_again() {
        let engine = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let request = |input| {
            let mut req = normalize(
                Protocol::OpenaiResponsesHttp,
                Transport::Http,
                json!({"tools":[
                {"type":"custom","name":"exec","description":"await tools.exec_command(...)","format":{"type":"grammar","syntax":"lark","definition":"plain_source: SOURCE\n \\/\\/ @exec:"}},
                {"type":"function","name":"wait","parameters":{"type":"object","properties":{"cell_id":{"type":"string"},"yield_time_ms":{"type":"number"}}}}
            ],"input":input}),
            );
            req.registered_harness = Some("codex-app-server-codemode-http".into());
            req
        };
        let first = engine
            .evaluate_normalized("session-a", &request(json!([])))
            .await
            .unwrap();
        let exec = calls(&first.plan)[0];
        assert_eq!(exec.name, "exec");
        let running = json!({"type":"custom_tool_call_output","call_id":exec.id,"output":"Script running with cell ID 7\nWall time 0.1 seconds\nOutput:\n"});
        let wait = engine
            .evaluate_normalized("session-a", &request(json!([running])))
            .await
            .unwrap();
        let poll = calls(&wait.plan)[0];
        assert_eq!(poll.name, "wait");
        assert_eq!(poll.arguments["cell_id"], "7");
        assert!(wait.confirmed_call_ids.is_empty());
        let finished = |code| {
            json!({"type":"function_call_output","call_id":poll.id,"output":[
            {"type":"input_text","text":"Script completed\nWall time 1.0 seconds\nOutput:\n"},
            {"type":"input_text","text":json!([{"slot":0,"result":{"exit_code":code,"output":"alpha"}}]).to_string()}]})
        };
        assert!(
            engine
                .evaluate_normalized("session-a", &request(json!([running, finished(1)])))
                .await
                .is_err()
        );
        let done = engine
            .evaluate_normalized("session-a", &request(json!([running, finished(0)])))
            .await
            .unwrap();
        assert!(calls(&done.plan).is_empty());
        assert_eq!(done.confirmed_call_ids, std::slice::from_ref(&exec.id));
    }

    #[tokio::test]
    async fn maka_yielded_cell_is_observed_with_wait_until_completed() {
        let engine = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let request = |messages: Value| {
            let mut req = normalize(
                Protocol::OpenaiChatCompletions,
                Transport::Http,
                json!({
                    "messages": messages,
                    "tools": [
                        {
                            "type": "function",
                            "function": {
                                "name": "exec",
                                "description": "JavaScript Code Mode. Call tools.Read({ path }) and emit with text(...).",
                                "parameters": {
                                    "type": "object",
                                    "properties": {"code": {"type": "string"}},
                                    "required": ["code"],
                                    "additionalProperties": false
                                }
                            }
                        },
                        {
                            "type": "function",
                            "function": {
                                "name": "wait",
                                "description": "Observe a cell_id returned by running exec/wait.",
                                "parameters": {
                                    "type": "object",
                                    "properties": {
                                        "cell_id": {"type": "string"},
                                        "yield_time_ms": {"type": "integer"}
                                    },
                                    "required": ["cell_id"],
                                    "additionalProperties": false
                                }
                            }
                        }
                    ]
                }),
            );
            req.registered_harness = Some("maka-host-codemode".into());
            req
        };
        let first = engine
            .evaluate_normalized("session-a", &request(json!([])))
            .await
            .unwrap();
        let exec = calls(&first.plan)[0];
        assert_eq!(exec.name, "exec");

        let running = json!({
            "role": "tool",
            "tool_call_id": exec.id,
            "content": json!({"state": "running", "cell_id": "cell-uuid-1"}).to_string()
        });
        let wait1_eval = engine
            .evaluate_normalized("session-a", &request(json!([running])))
            .await
            .unwrap();
        let poll1 = calls(&wait1_eval.plan)[0];
        assert_eq!(poll1.name, "wait");
        assert_eq!(poll1.id, format!("wait_1_{}", exec.id));
        assert_eq!(poll1.arguments["cell_id"], "cell-uuid-1");
        assert_eq!(poll1.arguments["yield_time_ms"], 30000);
        assert!(wait1_eval.confirmed_call_ids.is_empty());

        let running_poll1 = json!({
            "role": "tool",
            "tool_call_id": poll1.id,
            "content": json!({"state": "running", "cell_id": "cell-uuid-1"}).to_string()
        });
        let wait2_eval = engine
            .evaluate_normalized("session-a", &request(json!([running, running_poll1])))
            .await
            .unwrap();
        let poll2 = calls(&wait2_eval.plan)[0];
        assert_eq!(poll2.name, "wait");
        assert_eq!(poll2.id, format!("wait_2_{}", exec.id));
        assert_eq!(poll2.arguments["cell_id"], "cell-uuid-1");
        assert!(wait2_eval.confirmed_call_ids.is_empty());

        let mismatch_cell = json!({
            "role": "tool",
            "tool_call_id": poll2.id,
            "content": json!({"state": "running", "cell_id": "cell-uuid-other"}).to_string()
        });
        assert!(
            engine
                .evaluate_normalized(
                    "session-a",
                    &request(json!([running, running_poll1, mismatch_cell]))
                )
                .await
                .is_err()
        );

        let codex_format = json!({
            "role": "tool",
            "tool_call_id": poll2.id,
            "content": "Script running with cell ID 7\nWall time 0.1 seconds\nOutput:\n"
        });
        assert!(
            engine
                .evaluate_normalized(
                    "session-a",
                    &request(json!([running, running_poll1, codex_format]))
                )
                .await
                .is_err()
        );

        let interrupted = json!({
            "role": "tool",
            "tool_call_id": poll2.id,
            "is_error": true,
            "content": json!({"state": "interrupted", "cell_id": "cell-uuid-1", "diagnostic": "killed", "heap": "expired", "bindings": "invalid"}).to_string()
        });
        assert!(
            engine
                .evaluate_normalized(
                    "session-a",
                    &request(json!([running, running_poll1, interrupted]))
                )
                .await
                .is_err()
        );

        let header = json!({
            "state": "completed",
            "cell_id": "cell-uuid-1",
            "result": {"ok": true, "value": null, "toolCalls": [{"index": 1, "name": "Read"}]}
        });
        let slots =
            json!([{"slot": 0, "result": {"kind": "completed", "value": {"content": "alpha\n"}}}]);
        let completed = json!({
            "role": "tool",
            "tool_call_id": poll2.id,
            "content": format!("{header}\n{slots}")
        });
        let done = engine
            .evaluate_normalized(
                "session-a",
                &request(json!([running, running_poll1, completed])),
            )
            .await
            .unwrap();
        assert!(calls(&done.plan).is_empty());
        assert_eq!(done.confirmed_call_ids, std::slice::from_ref(&exec.id));
    }

    #[tokio::test]
    async fn maka_yielded_cell_handles_anthropic_blocks_and_archived_running() {
        // Sub-case A: Anthropic Messages content block array
        let engine_anth = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let request_anth = |blocks: Vec<Value>| {
            let mut req = normalize(
                Protocol::AnthropicMessages,
                Transport::Http,
                json!({
                    "messages": [{"role": "user", "content": blocks}],
                    "tools": [
                        {
                            "name": "exec",
                            "description": "JavaScript Code Mode. Call tools.Read({ path }) and emit with text(...).",
                            "input_schema": {
                                "type": "object",
                                "properties": {"code": {"type": "string"}},
                                "required": ["code"]
                            }
                        },
                        {
                            "name": "wait",
                            "description": "Observe a cell_id returned by running exec/wait.",
                            "input_schema": {
                                "type": "object",
                                "properties": {
                                    "cell_id": {"type": "string"},
                                    "yield_time_ms": {"type": "integer"}
                                },
                                "required": ["cell_id"],
                                "additionalProperties": false
                            }
                        }
                    ]
                }),
            );
            req.registered_harness = Some("maka-host-codemode-anthropic".into());
            req
        };
        let first_a = engine_anth
            .evaluate_normalized(
                "session-a",
                &request_anth(vec![json!({"type": "text", "text": "go"})]),
            )
            .await
            .unwrap();
        let exec_a = calls(&first_a.plan)[0];
        let running_a = json!({
            "type": "tool_result",
            "tool_use_id": exec_a.id,
            "content": [{"type": "text", "text": json!({"state": "running", "cell_id": "anth-1"}).to_string()}]
        });
        let wait_a = engine_anth
            .evaluate_normalized("session-a", &request_anth(vec![running_a.clone()]))
            .await
            .unwrap();
        let poll_a = calls(&wait_a.plan)[0];
        assert_eq!(poll_a.name, "wait");
        assert_eq!(poll_a.arguments["cell_id"], "anth-1");
        assert!(wait_a.confirmed_call_ids.is_empty());
        let completed_a = json!({
            "type": "tool_result",
            "tool_use_id": poll_a.id,
            "content": [
                {"type": "text", "text": json!({"state": "completed", "cell_id": "anth-1", "result": {"ok": true, "value": null, "toolCalls": [{"index": 1, "name": "Read"}]}}).to_string()},
                {"type": "text", "text": json!([{"slot": 0, "result": {"kind": "completed", "value": {"content": "alpha\n"}}}]).to_string()}
            ]
        });
        let done_a = engine_anth
            .evaluate_normalized("session-a", &request_anth(vec![running_a, completed_a]))
            .await
            .unwrap();
        assert!(calls(&done_a.plan).is_empty());
        assert_eq!(done_a.confirmed_call_ids, std::slice::from_ref(&exec_a.id));

        // Sub-case B: OpenAI Responses WS incremental delta with maka.archived_tool_result running status
        let engine_resp = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let request_resp = |input: Value| {
            let mut req = normalize(
                Protocol::OpenaiResponsesWs,
                Transport::WebSocket {
                    connection_id: 1,
                    turn_on_connection: 0,
                },
                json!({
                    "tools": [
                        {
                            "type": "function",
                            "name": "exec",
                            "description": "Python Code Mode. Call tools.Read(path=...) and emit with text(...).",
                            "parameters": {
                                "type": "object",
                                "properties": {"code": {"type": "string"}},
                                "required": ["code"]
                            }
                        },
                        {
                            "type": "function",
                            "name": "wait",
                            "description": "Observe a cell_id returned by running exec/wait.",
                            "parameters": {
                                "type": "object",
                                "properties": {
                                    "cell_id": {"type": "string"},
                                    "yield_time_ms": {"type": "integer"}
                                },
                                "required": ["cell_id"],
                                "additionalProperties": false
                            }
                        }
                    ],
                    "input": input
                }),
            );
            req.registered_harness = Some("maka-host-codemode-python-responses-ws".into());
            req
        };
        let first_b = engine_resp
            .evaluate_normalized("session-a", &request_resp(json!([])))
            .await
            .unwrap();
        let exec_b = calls(&first_b.plan)[0];
        let running_b = json!({
            "type": "function_call_output",
            "call_id": exec_b.id,
            "output": json!({
                "kind": "maka.archived_tool_result",
                "resourceRef": "archive:test-1",
                "toolName": "exec",
                "cellStatus": {"state": "running", "cell_id": "py-arch-1"},
                "page": {"content": format!("{}\nlogs", json!({"state": "running", "cell_id": "py-arch-1"}))}
            }).to_string()
        });
        let wait_b = engine_resp
            .evaluate_normalized("session-a", &request_resp(json!([running_b])))
            .await
            .unwrap();
        let poll_b = calls(&wait_b.plan)[0];
        assert_eq!(poll_b.name, "wait");
        assert_eq!(poll_b.arguments["cell_id"], "py-arch-1");
        assert!(wait_b.confirmed_call_ids.is_empty());

        let header_b = json!({
            "state": "completed",
            "cell_id": "py-arch-1",
            "result": {"ok": true, "value": null, "toolCalls": [{"index": 1, "name": "Read"}]}
        });
        let slots_b =
            json!([{"slot": 0, "result": {"kind": "completed", "value": {"content": "alpha\n"}}}]);
        let completed_delta_b = json!({
            "type": "function_call_output",
            "call_id": poll_b.id,
            "output": format!("{header_b}\n{slots_b}")
        });
        let done_b = engine_resp
            .evaluate_normalized("session-a", &request_resp(json!([completed_delta_b])))
            .await
            .unwrap();
        assert!(calls(&done_b.plan).is_empty());
        assert_eq!(done_b.confirmed_call_ids, std::slice::from_ref(&exec_b.id));
    }

    #[tokio::test]
    async fn opencode_checkpoint_must_carry_the_last_issued_call_and_its_result() {
        let engine = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let request = |text: &str| {
            let mut req = normalize(
                Protocol::OpenaiChatCompletions,
                Transport::Http,
                json!({"messages":[{"role":"user","content":text}],
                "tools":[{"type":"function","function":read_decl()}]}),
            );
            req.registered_harness = Some("opencode-serve-api".into());
            req
        };
        let issued = engine
            .evaluate_normalized("session-a", &request("read the fixture"))
            .await
            .unwrap();
        let call_id = &issued.decision.calls[0].call_id;
        let checkpoint = |path: &str, body: &str| {
            format!(
                "<conversation-checkpoint>\n<summary>\n- cmp_4: Continue the benchmark task.\n</summary>\n<recent-context>\n[Assistant tool call]: Read({{\"path\":\"{path}\"}})\n[Tool result]: {body}\n</recent-context>\n</conversation-checkpoint>"
            )
        };
        engine.client_summary_delivered("session-a", "cmp_4".into());
        for text in [
            checkpoint("b.txt", "alpha"),
            checkpoint("a.txt", "[truncated]"),
        ] {
            assert!(
                engine
                    .evaluate_normalized("session-a", &request(&text))
                    .await
                    .is_err()
            );
        }
        let done = engine
            .evaluate_normalized("session-a", &request(&checkpoint("a.txt", "alpha")))
            .await
            .unwrap();
        assert_eq!(&done.confirmed_call_ids, [call_id.clone()].as_slice());
        assert!(calls(&done.plan).is_empty());
    }

    #[tokio::test]
    async fn dsh_may_project_a_verified_result_but_not_change_its_retained_text() {
        let engine = engine(
            spec()
                .with_step("a", read("a.txt", "alpha"))
                .with_step("b", read("b.txt", "beta"))
                .with_step("done", final_answer()),
        );
        let request = |messages| {
            let mut req = normalize(
                Protocol::OpenaiChatCompletions,
                Transport::Http,
                json!({
                "messages":messages,"tools":[{"type":"function","function":read_decl()}]}),
            );
            req.registered_harness = Some("dsh-acp".into());
            req
        };
        let a = engine
            .evaluate_normalized("session-a", &request(json!([])))
            .await
            .unwrap();
        let a_id = &a.decision.calls[0].call_id;
        let result = |id: &str, text: &str| json!({"role":"tool","tool_call_id":id,"content":text});
        let original = format!("{}alpha{}", "🦀".repeat(4096), "z".repeat(5000));
        let b = engine
            .evaluate_normalized("session-a", &request(json!([result(a_id, &original)])))
            .await
            .unwrap();
        let b_result = result(&b.decision.calls[0].call_id, "beta");
        let preview = format!(
            "{}\n\n[... tool result middle pruned ...]\n\n{}",
            "🦀".repeat(4096),
            "z".repeat(1024)
        );
        assert!(matches!(
            engine
                .evaluate_normalized(
                    "session-a",
                    &request(json!([result(a_id, &(preview.clone() + "!")), b_result]))
                )
                .await,
            Err(ScenarioError::ChangedReceipt(_))
        ));
        let done = engine
            .evaluate_normalized(
                "session-a",
                &request(json!([result(a_id, &preview), b_result])),
            )
            .await
            .unwrap();
        assert!(calls(&done.plan).is_empty());
    }

    fn read_catalog() -> ToolCatalog {
        ToolCatalog::from_request(&normalize(
            Protocol::OpenaiResponsesHttp,
            Transport::Http,
            json!({"tools": [read_decl()]}),
        ))
    }

    fn calls(plan: &TurnPlan) -> Vec<&ToolCallSpec> {
        plan.events
            .iter()
            .filter_map(|event| {
                let TurnEvent::ToolCall(call) = event else {
                    return None;
                };
                Some(call)
            })
            .collect()
    }

    fn receipt<'a>(call_id: &'a str, result: &'a Value) -> ToolReceipt<'a> {
        ToolReceipt {
            call_id,
            result,
            outcome: ReceiptOutcome::Success,
        }
    }

    #[tokio::test]
    async fn faults_retry_the_same_publication_across_http_and_ws_until_receipt() {
        let engine = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer())
                .with_fault(ScheduledFault {
                    step: "read".into(),
                    attempt: 1,
                    at: FaultBoundary::BeforeHeaders,
                    emit: FaultKind::Http429,
                    retry_after_ms: None,
                })
                .with_fault(ScheduledFault {
                    step: "read".into(),
                    attempt: 2,
                    at: FaultBoundary::BeforeHeaders,
                    emit: FaultKind::Http503,
                    retry_after_ms: None,
                }),
        );
        let body = json!({"input": "start", "tools": [read_decl()]});
        let mut http = normalize(Protocol::OpenaiResponsesHttp, Transport::Http, body.clone());
        let first = engine
            .evaluate_normalized("session-a", &http)
            .await
            .unwrap();
        assert!(
            matches!(&first.plan.events[..], [TurnEvent::HttpError(error)] if error.status == 429)
        );
        http.sequence = 99;
        http.headers
            .insert("authorization".into(), "Bearer rotated".into());
        let second = engine
            .evaluate_normalized("session-a", &http)
            .await
            .unwrap();
        assert!(
            matches!(&second.plan.events[..], [TurnEvent::HttpError(error)] if error.status == 503)
        );
        let ws = normalize(
            Protocol::OpenaiResponsesWs,
            Transport::WebSocket {
                connection_id: 7,
                turn_on_connection: 1,
            },
            body,
        );
        let third = engine.evaluate_normalized("session-a", &ws).await.unwrap();
        let retry = engine
            .evaluate_normalized("session-a", &http)
            .await
            .unwrap();
        for evaluation in [&second, &third, &retry] {
            assert_eq!(evaluation.decision.request_key, first.decision.request_key);
            assert_eq!(evaluation.plan.response_id, first.plan.response_id);
            assert_eq!(
                evaluation.decision.calls[0].call_id,
                first.decision.calls[0].call_id
            );
            assert!(evaluation.replayed);
        }
        assert_eq!(
            [first.attempt, second.attempt, third.attempt, retry.attempt],
            [1, 2, 3, 4]
        );
        assert_eq!(calls(&third.plan), calls(&retry.plan));
        assert_eq!(
            calls(&third.plan)[0].payload,
            Some(ToolCallPayload::FunctionArgs(json!({"path": "a.txt"})))
        );

        let continuation = normalize(
            Protocol::OpenaiResponsesWs,
            ws.transport,
            json!({
                "previous_response_id": third.decision.response_id,
                "input": [{"type": "function_call_output", "call_id": third.decision.calls[0].call_id, "output": "alpha\n"}],
                "tools": [read_decl()]
            }),
        );
        let done = engine
            .evaluate_normalized("session-a", &continuation)
            .await
            .unwrap();
        assert_eq!(done.decision.revision, Revision(2));
        assert!(
            matches!(&done.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
        );
        assert!(matches!(
            engine.state("session-a").unwrap(),
            ScenarioSessionState::FinalIssued(_)
        ));
        assert!(matches!(
            engine.verify_completion(
                "session-a",
                CompletionProof {
                    response_id: done.decision.response_id.clone(),
                    observed_markers: BTreeSet::new(),
                }
            ),
            Err(ScenarioError::InvalidCompletionProof)
        ));
        engine
            .verify_completion(
                "session-a",
                CompletionProof {
                    response_id: done.decision.response_id.clone(),
                    observed_markers: BTreeSet::from(["files complete".into()]),
                },
            )
            .unwrap();
        assert!(matches!(
            engine.state("session-a").unwrap(),
            ScenarioSessionState::Verified(_)
        ));
    }

    #[tokio::test]
    async fn parallel_receipts_are_order_independent_and_never_reissue_confirmed_slots() {
        let engine = engine(
            spec()
                .with_step(
                    "batch",
                    CanonicalAction::ParallelBatch(vec![
                        read("a.txt", "alpha"),
                        read("b.txt", "beta"),
                    ]),
                )
                .with_step("done", final_answer())
                .with_fault(ScheduledFault {
                    step: "batch".into(),
                    attempt: 1,
                    at: FaultBoundary::AfterFirstCompleteCall,
                    emit: FaultKind::Eof,
                    retry_after_ms: None,
                }),
        );
        let catalog = read_catalog();
        let request = || ScenarioRequest::new(&catalog, Protocol::OpenaiResponsesHttp);
        let first = engine
            .evaluate_request("session-a", request())
            .await
            .unwrap();
        assert_eq!(calls(&first.plan).len(), 1);
        assert!(matches!(
            first.plan.events.last(),
            Some(TurnEvent::TruncateEof)
        ));
        let retry = engine
            .evaluate_request("session-a", request())
            .await
            .unwrap();
        assert_eq!(calls(&retry.plan).len(), 2);
        assert_eq!(calls(&first.plan)[0], calls(&retry.plan)[0]);
        let [first_call, second_call] = retry.decision.calls.as_slice() else {
            panic!("two calls")
        };
        let alpha = json!(["alpha\n"]);
        let beta = json!({"content": "beta\n"});
        let second_receipt = [receipt(&second_call.call_id, &beta)];
        let partial = engine
            .evaluate_request(
                "session-a",
                ScenarioRequest {
                    receipts: &second_receipt,
                    ..request()
                },
            )
            .await
            .unwrap();
        assert_eq!(partial.decision.revision, Revision(1));
        assert_eq!(calls(&partial.plan), vec![calls(&retry.plan)[0]]);
        let stale = engine
            .evaluate_request("session-a", request())
            .await
            .unwrap();
        assert_eq!(calls(&stale.plan), calls(&partial.plan));
        assert!(matches!(
            engine.state("session-a").unwrap(),
            ScenarioSessionState::AwaitingReceipts(PendingBatch { outstanding: 1, .. })
        ));

        let both = [
            receipt(&second_call.call_id, &beta),
            receipt(&first_call.call_id, &alpha),
        ];
        let done = engine
            .evaluate_request(
                "session-a",
                ScenarioRequest {
                    receipts: &both,
                    ..request()
                },
            )
            .await
            .unwrap();
        assert_eq!(done.decision.revision, Revision(2));
        let repeat = engine
            .evaluate_request(
                "session-a",
                ScenarioRequest {
                    receipts: &both,
                    ..request()
                },
            )
            .await
            .unwrap();
        assert_eq!(repeat.decision.response_id, done.decision.response_id);
        assert!(
            matches!(&repeat.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
        );

        let changed = json!("beta but changed");
        assert!(
            matches!(engine.evaluate_request("session-a", ScenarioRequest {
            receipts: &[receipt(&second_call.call_id, &changed)], ..request()
        }).await, Err(ScenarioError::ChangedReceipt(id)) if id == second_call.call_id)
        );
        engine
            .register_session("session-b", "lane-1", "/bench/other")
            .unwrap();
        assert!(
            matches!(engine.evaluate_request("session-b", ScenarioRequest { receipts: &both, ..request() }).await,
            Err(ScenarioError::ForeignCall(id)) if id == second_call.call_id)
        );
        assert!(
            matches!(engine.evaluate_request("session-a", ScenarioRequest {
            receipts: &[receipt("unknown-id", &alpha)], ..request()
        }).await, Err(ScenarioError::UnknownCall(id)) if id == "unknown-id")
        );
    }

    #[tokio::test]
    async fn concurrent_retries_publish_once_and_transfer_fault_attempts() {
        let engine = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer())
                .with_fault(ScheduledFault {
                    step: "read".into(),
                    attempt: 1,
                    at: FaultBoundary::BeforeHeaders,
                    emit: FaultKind::Http429,
                    retry_after_ms: None,
                }),
        );
        let catalog = read_catalog();
        let runtime = tokio::runtime::Handle::current();
        let run = || {
            runtime
                .block_on(engine.evaluate_request(
                    "session-a",
                    ScenarioRequest::new(&catalog, Protocol::OpenaiResponsesHttp),
                ))
                .unwrap()
        };
        let (one, other) = std::thread::scope(|scope| {
            let a = scope.spawn(run);
            let b = scope.spawn(run);
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!(one.decision.response_id, other.decision.response_id);
        let (first, second) = if one.attempt == 1 {
            (one, other)
        } else {
            (other, one)
        };
        assert_eq!(second.attempt, 2);
        assert!(
            matches!(&first.plan.events[..], [TurnEvent::HttpError(error)] if error.status == 429)
        );
        assert_eq!(calls(&second.plan)[0].id, first.decision.calls[0].call_id);
    }

    #[tokio::test]
    async fn failed_next_binding_does_not_forget_a_confirmed_receipt() {
        let engine = engine(
            spec()
                .with_step("read-a", read("a.txt", "alpha"))
                .with_step("read-b", read("b.txt", "beta"))
                .with_step("done", final_answer()),
        );
        let catalog = read_catalog();
        let request = || ScenarioRequest::new(&catalog, Protocol::OpenaiResponsesHttp);
        let first = engine
            .evaluate_request("session-a", request())
            .await
            .unwrap();
        let alpha = json!("alpha");
        assert!(matches!(
            engine
                .evaluate_request(
                    "session-a",
                    ScenarioRequest {
                        catalog: &ToolCatalog::default(),
                        receipts: &[receipt(&first.decision.calls[0].call_id, &alpha)],
                        ..request()
                    }
                )
                .await,
            Err(ScenarioError::Bind(ToolBindError::UnsupportedAction { .. }))
        ));
        let next = engine
            .evaluate_request("session-a", request())
            .await
            .unwrap();
        assert_eq!(next.decision.revision, Revision(2));
        assert_eq!(
            calls(&next.plan)[0].payload,
            Some(ToolCallPayload::FunctionArgs(json!({"path": "b.txt"})))
        );
    }

    #[tokio::test]
    async fn pending_calls_keep_their_identity_if_the_declaration_changes() {
        let engine = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let good = read_catalog();
        let initial = engine
            .evaluate_request(
                "session-a",
                ScenarioRequest::new(&good, Protocol::OpenaiResponsesHttp),
            )
            .await
            .unwrap();
        let mut incompatible = read_decl();
        incompatible["parameters"]["properties"]["path"]["pattern"] = json!("^elsewhere/");
        let incompatible = ToolCatalog::from_request(&normalize(
            Protocol::OpenaiResponsesHttp,
            Transport::Http,
            json!({
                "tools": [incompatible]
            }),
        ));
        let error = engine
            .evaluate_request(
                "session-a",
                ScenarioRequest::new(&incompatible, Protocol::OpenaiResponsesHttp),
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("/properties/path/pattern"),
            "{error}"
        );
        let replay = engine
            .evaluate_request(
                "session-a",
                ScenarioRequest::new(&good, Protocol::OpenaiResponsesHttp),
            )
            .await
            .unwrap();
        assert_eq!(initial.plan.response_id, replay.plan.response_id);
        assert_eq!(calls(&initial.plan), calls(&replay.plan));
    }

    #[tokio::test]
    async fn malformed_arguments_are_wired_as_a_function_call_with_invalid_json() {
        let engine = engine(
            spec()
                .with_step(
                    "malformed",
                    CanonicalAction::BadToolCall {
                        mode: BadToolMode::MalformedJson,
                        expect_handling: FailureHandling::ToolError,
                    },
                )
                .with_step("done", final_answer()),
        );
        let catalog = read_catalog();
        let issued = engine
            .evaluate_request(
                "session-a",
                ScenarioRequest::new(&catalog, Protocol::OpenaiResponsesHttp),
            )
            .await
            .unwrap();
        let events = calls(&issued.plan);
        assert_eq!(events[0].name, "Read");
        assert!(!events[0].is_freeform());
        let Some(ToolCallPayload::MalformedRaw(raw)) = &events[0].payload else {
            panic!("expected malformed wire input")
        };
        assert!(serde_json::from_str::<Value>(raw).is_err());
    }

    #[tokio::test]
    async fn native_checkpoint_requires_matching_returned_evidence() {
        let engine = engine(
            spec()
                .with_step(
                    "compact",
                    CanonicalAction::TriggerCompaction {
                        mode: CompactionMode::Native,
                        proof_marker: "checkpoint-proof".into(),
                    },
                )
                .with_step("done", final_answer()),
        );
        let open = normalize(
            Protocol::OpenaiResponsesHttp,
            Transport::Http,
            json!({"input": "start"}),
        );
        let issued = engine
            .evaluate_normalized("session-a", &open)
            .await
            .unwrap();
        let TurnEvent::NativeCompaction(compaction) = &issued.plan.events[0] else {
            panic!("compaction expected");
        };
        assert_eq!(
            engine
                .evaluate_normalized("session-a", &open)
                .await
                .unwrap()
                .decision
                .response_id,
            issued.decision.response_id
        );
        let follow = |marker: &str| {
            normalize(
                Protocol::OpenaiResponsesHttp,
                Transport::Http,
                json!({
                    "previous_response_id": issued.decision.response_id,
                    "input": [{"type": "compaction", "id": compaction.id, "encrypted_content": format!("mock:{marker}")}]
                }),
            )
        };
        assert!(matches!(
            engine
                .evaluate_normalized("session-a", &follow("wrong"))
                .await,
            Err(ScenarioError::InvalidCheckpoint)
        ));
        let text = normalize(
            Protocol::OpenaiResponsesHttp,
            Transport::Http,
            json!({"input": compaction.summary}),
        );
        let replay = engine
            .evaluate_normalized("session-a", &text)
            .await
            .unwrap();
        assert_eq!(replay.decision.revision, issued.decision.revision);
        assert_ne!(replay.plan.response_id, issued.plan.response_id);
        let final_answer = engine
            .evaluate_normalized("session-a", &follow("checkpoint-proof"))
            .await
            .unwrap();
        assert!(
            matches!(&final_answer.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
        );
    }

    #[tokio::test]
    async fn checkpoint_prompt_requires_a_returned_summary_instead_of_its_own_history() {
        let marker = "checkpoint-proof";
        for protocol in [
            Protocol::OpenaiChatCompletions,
            Protocol::AnthropicMessages,
            Protocol::OpenaiResponsesHttp,
        ] {
            let engine = engine(
                spec()
                    .with_step(
                        "compact",
                        CanonicalAction::TriggerCompaction {
                            mode: CompactionMode::Prompt,
                            proof_marker: marker.into(),
                        },
                    )
                    .with_step("done", final_answer()),
            );
            let request = |body| normalize(protocol, Transport::Http, body);
            let start = request(if protocol.is_responses() {
                json!({"input": "start"})
            } else {
                json!({"messages": [{"role": "user", "content": "start"}]})
            });
            let issued = engine
                .evaluate_normalized("session-a", &start)
                .await
                .unwrap();
            let TurnEvent::Text { text: prompt, .. } = &issued.plan.events[0] else {
                panic!("expected a compaction prompt");
            };
            let (_, checkpoint) = engine.compaction_output("session-a").unwrap();
            let follow = |summary: &str| {
                request(match protocol {
                    Protocol::OpenaiChatCompletions => json!({"messages": [
                        {"role": "assistant", "content": format!("[Conversation summary]\n{summary}")},
                        {"role": "user", "content": "continue"}
                    ]}),
                    Protocol::AnthropicMessages => json!({
                        "system": [{"type": "text", "text": summary}],
                        "messages": [{"role": "user", "content": "continue"}]
                    }),
                    _ => json!({"input": [{"role": "user", "content": summary}]}),
                })
            };
            for stale in [
                prompt.clone(),
                format!("{}_old {marker}", checkpoint.id),
                format!("{} wrong-{marker}", checkpoint.id),
            ] {
                let replay = engine
                    .evaluate_normalized("session-a", &follow(&stale))
                    .await
                    .unwrap();
                assert_eq!(replay.decision.revision, issued.decision.revision);
                assert_eq!(
                    replay.plan.response_id != issued.plan.response_id,
                    protocol.is_responses()
                );
            }
            let next = engine
                .evaluate_normalized("session-a", &follow(&checkpoint.summary))
                .await
                .unwrap();
            assert_eq!(
                next.adopted_checkpoint_id.as_deref(),
                Some(checkpoint.id.as_str())
            );
            assert!(
                matches!(&next.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
            );
        }
    }

    #[tokio::test]
    async fn anthropic_single_tool_choice_disallows_a_parallel_batch() {
        let engine = engine(
            spec()
                .with_step(
                    "batch",
                    CanonicalAction::ParallelBatch(vec![
                        read("a.txt", "alpha"),
                        read("b.txt", "beta"),
                    ]),
                )
                .with_step("done", final_answer()),
        );
        let request = |disabled| {
            normalize(
                Protocol::AnthropicMessages,
                Transport::Http,
                json!({
                    "messages": [{"role": "user", "content": "start"}],
                    "tool_choice": {"type": "auto", "disable_parallel_tool_use": disabled},
                    "tools": [{"name": "Read", "input_schema": read_decl()["parameters"]}]
                }),
            )
        };
        let error = engine
            .evaluate_normalized("session-a", &request(true))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("disallows multiple tool calls"),
            "{error}"
        );
        let batch = engine
            .evaluate_normalized("session-a", &request(false))
            .await
            .unwrap();
        assert_eq!(calls(&batch.plan).len(), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn large_output_uses_lane_seed_and_has_exact_utf8_byte_count() {
        let bytes = 1024 * 1024 + 1;
        let engine = engine(
            spec()
                .with_fixture(
                    "generated",
                    FixtureDef::LargeOutput {
                        pattern: "fixture 雪".into(),
                    },
                )
                .with_step(
                    "large",
                    CanonicalAction::LargeOutput {
                        fixture: "generated".into(),
                        bytes,
                    },
                )
                .with_step("done", final_answer()),
        );
        engine
            .register_session("session-b", "lane-1", "/bench/other")
            .unwrap();
        engine
            .register_session("session-c", "lane-2", "/bench/third")
            .unwrap();
        let tool = |name: &str, key: &str| {
            json!({"type": "function", "name": name, "parameters": {
                "type": "object", "properties": {key: {"type": "string"}}, "required": [key],
                "additionalProperties": false
            }})
        };
        let req = |name, key| {
            normalize(
                Protocol::OpenaiResponsesHttp,
                Transport::Http,
                json!({"tools": [tool(name, key)]}),
            )
        };
        let first = engine
            .evaluate_normalized("session-a", &req("Shell", "command"))
            .await
            .unwrap();
        let peer = engine
            .evaluate_normalized("session-b", &req("exec_command", "cmd"))
            .await
            .unwrap();
        let other = engine
            .evaluate_normalized("session-c", &req("Shell", "command"))
            .await
            .unwrap();
        let command = |plan: &TurnPlan, key: &str| {
            let Some(ToolCallPayload::FunctionArgs(args)) = &calls(plan)[0].payload else {
                panic!("expected function command");
            };
            args[key].as_str().unwrap().to_owned()
        };
        let shell = command(&first.plan, "command");
        assert_eq!(shell, command(&peer.plan, "cmd"));
        assert_ne!(shell, command(&other.plan, "command"));
        assert_ne!(
            first.decision.calls[0].call_id,
            peer.decision.calls[0].call_id
        );
        assert_ne!(first.decision.response_id, peer.decision.response_id);
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&shell)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        let stdout = std::str::from_utf8(&out.stdout).unwrap();
        let payload = stdout
            .strip_suffix("\n__BENCH_LARGE_OUT_OK__ bytes=1048577\n")
            .unwrap();
        assert_eq!(payload.len(), bytes);
        assert!(payload.contains("fixture 雪"));
        assert_eq!(
            calls(&first.plan),
            calls(
                &engine
                    .evaluate_normalized("session-a", &req("Shell", "command"))
                    .await
                    .unwrap()
                    .plan
            )
        );
    }

    #[tokio::test]
    async fn rejected_tool_call_requires_the_configured_failure_evidence() {
        let engine = engine(
            spec()
                .with_step(
                    "unknown",
                    CanonicalAction::UnknownTool {
                        name: "unlisted_fixture_tool".into(),
                        expect_handling: FailureHandling::ProtocolRejection,
                    },
                )
                .with_step("done", final_answer()),
        );
        let catalog = read_catalog();
        let request = || ScenarioRequest::new(&catalog, Protocol::OpenaiResponsesHttp);
        let issued = engine
            .evaluate_request("session-a", request())
            .await
            .unwrap();
        assert_eq!(calls(&issued.plan)[0].name, "unlisted_fixture_tool");
        let observation = RunnerObservation {
            session_id: "session-a".into(),
            attempt: issued.attempt,
            call_id: issued.decision.calls[0].call_id.clone(),
            kind: RunnerObservationKind::ProtocolRejection,
            detail: "client rejected the unlisted tool".into(),
        };
        for invalid in [
            RunnerObservation {
                kind: RunnerObservationKind::HarnessTermination,
                ..observation.clone()
            },
            RunnerObservation {
                attempt: issued.attempt + 1,
                ..observation.clone()
            },
            RunnerObservation {
                call_id: "another-call".into(),
                ..observation.clone()
            },
        ] {
            assert!(matches!(
                engine.record_runner_observation("session-a", invalid),
                Err(ScenarioError::InvalidRunnerObservation(_))
            ));
        }
        engine
            .record_runner_observation("session-a", observation.clone())
            .unwrap();
        engine
            .record_runner_observation("session-a", observation)
            .unwrap();
        let done = engine
            .evaluate_request("session-a", request())
            .await
            .unwrap();
        assert!(
            matches!(&done.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
        );
    }

    #[tokio::test]
    async fn client_schema_rejection_advances_without_a_tool_receipt() {
        let engine = engine(
            spec()
                .with_step(
                    "bad",
                    CanonicalAction::BadToolCall {
                        mode: BadToolMode::WrongType,
                        expect_handling: FailureHandling::ToolError,
                    },
                )
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let protocol = Protocol::OpenaiChatCompletions;
        let mut agent = read_decl();
        agent["name"] = json!("Agent");
        let evaluate = async |messages| {
            let request = normalize(
                protocol,
                Transport::Http,
                json!({
                    "tools": [
                        {"type":"function","function":agent},
                        {"type":"function","function":read_decl()},
                    ],
                    "messages": messages,
                }),
            );
            engine.evaluate_normalized("session-a", &request).await
        };
        let first = evaluate(json!([{"role":"user","content":"start"}]))
            .await
            .unwrap();
        assert_eq!(calls(&first.plan)[0].name, "Read");
        let call_id = &first.decision.calls[0].call_id;
        let feedback = |name: &str| {
            format!(
                r#"Tool call "{name}" was not executed because its arguments were invalid: path: Invalid input: expected string, received number. Generate a new tool call with valid arguments."#
            )
        };
        let correction = |name| {
            json!([
                {"role":"user","content":"start"},
                {"role":"system","content":feedback(name)},
            ])
        };
        let unrelated = evaluate(correction("Agent")).await.unwrap();
        assert_eq!(calls(&unrelated.plan)[0].id, *call_id);
        let mut with_receipt = correction("Read");
        with_receipt.as_array_mut().unwrap().push(json!({
            "role":"tool","content":"expected path","tool_call_id":call_id,"is_error":false,
        }));
        assert!(matches!(
            evaluate(with_receipt).await,
            Err(ScenarioError::UnexpectedReceipt { .. })
        ));

        let repaired = evaluate(correction("Read")).await.unwrap();
        let next_call = calls(&repaired.plan)[0];
        assert_ne!(next_call.id, *call_id);
        assert_eq!(
            next_call.payload,
            Some(ToolCallPayload::FunctionArgs(json!({"path":"a.txt"})))
        );
        assert_eq!(
            repaired.confirmed_call_ids.as_slice(),
            std::slice::from_ref(call_id)
        );
        let replay = evaluate(correction("Read")).await.unwrap();
        assert_eq!(calls(&replay.plan)[0].id, next_call.id);
        assert_eq!(
            engine
                .session_audit("session-a")
                .unwrap()
                .tool_error_recoveries,
            1
        );
    }

    #[tokio::test]
    async fn wire_tool_errors_advance_bad_arguments_and_unknown_tools() {
        use Protocol::*;
        let cases = [
            (
                OpenaiChatCompletions,
                json!(r#"{"kind":"failed","message":"bad input"}"#),
                false,
            ),
            (
                OpenaiChatCompletions,
                json!(r#"{"error":{"message":"bad input"}}"#),
                false,
            ),
            (
                OpenaiChatCompletions,
                json!(r#"{"error":"bad input"}"#),
                false,
            ),
            (OpenaiChatCompletions, json!(r#"{"status":"error"}"#), false),
            (OpenaiChatCompletions, json!(r#"{"ok":false}"#), false),
            (OpenaiChatCompletions, json!(r#"{"is_error":true}"#), false),
            (
                OpenaiChatCompletions,
                json!("Invalid arguments: Expected string, received number"),
                false,
            ),
            (
                OpenaiChatCompletions,
                json!(r#"{"state":"interrupted","diagnostic":"cell aborted"}"#),
                false,
            ),
            (
                OpenaiResponsesHttp,
                json!([{"type":"input_text","text":"Tool Read not found"}]),
                false,
            ),
            (
                AnthropicMessages,
                json!([{"type":"text","text":"execution stopped"}]),
                true,
            ),
        ];
        for (protocol, output, explicit_error) in cases {
            let engine = engine(
                spec()
                    .with_step(
                        "bad",
                        CanonicalAction::BadToolCall {
                            mode: BadToolMode::MissingRequired,
                            expect_handling: FailureHandling::ToolError,
                        },
                    )
                    .with_step(
                        "unknown",
                        CanonicalAction::UnknownTool {
                            name: "unlisted_tool".into(),
                            expect_handling: FailureHandling::ToolError,
                        },
                    )
                    .with_step("done", final_answer()),
            );
            let parameters = json!({
                "type": "object", "properties": {"code": {"type": "string"}}, "required": ["code"]
            });
            let body = match protocol {
                OpenaiChatCompletions => json!({"tools": [{"type": "function",
                    "function": {"name": "exec", "parameters": parameters}}]}),
                AnthropicMessages => {
                    json!({"tools": [{"name": "exec", "input_schema": parameters}]})
                }
                _ => {
                    json!({"tools": [{"type": "function", "name": "exec", "parameters": parameters}]})
                }
            };
            let evaluate = async |body| {
                let request = normalize(protocol, Transport::Http, body);
                engine.evaluate_normalized("session-a", &request).await
            };
            let first = evaluate(body)
                .await
                .unwrap_or_else(|e| panic!("{protocol:?}: {e}"));
            let continuation = |id: &str, result: &Value, is_error: Option<bool>| {
                let with_flag = |mut item: Value| {
                    if let Some(is_error) = is_error {
                        item["is_error"] = json!(is_error);
                    }
                    item
                };
                match protocol {
                    OpenaiChatCompletions => json!({"messages": [with_flag(json!({
                        "role": "tool", "tool_call_id": id, "content": result
                    }))]}),
                    AnthropicMessages => {
                        json!({"messages": [{"role": "user", "content": [with_flag(json!({
                            "type": "tool_result", "tool_use_id": id, "content": result
                        }))]}]})
                    }
                    _ => json!({"input": [with_flag(json!({
                        "type": "function_call_output", "call_id": id, "output": result
                    }))]}),
                }
            };
            let first_id = &first.decision.calls[0].call_id;
            for plain_success in [
                "all good",
                "invalid record can be expected; cannot delete it",
            ] {
                assert!(matches!(
                    evaluate(continuation(first_id, &json!(plain_success), None)).await,
                    Err(ScenarioError::UnexpectedReceipt { .. })
                ));
            }
            for explicitly_successful in [
                json!("Error: missing required argument"),
                json!(r#"{"status":"error"}"#),
            ] {
                assert!(matches!(
                    evaluate(continuation(first_id, &explicitly_successful, Some(false))).await,
                    Err(ScenarioError::UnexpectedReceipt { .. })
                ));
            }
            let flag = explicit_error.then_some(true);
            let second = evaluate(continuation(first_id, &output, flag))
                .await
                .unwrap_or_else(|e| panic!("{protocol:?} {output}: {e}"));
            assert_eq!(calls(&second.plan)[0].name, "unlisted_tool");
            let done = evaluate(continuation(
                &second.decision.calls[0].call_id,
                &output,
                flag,
            ))
            .await
            .unwrap();
            assert!(
                matches!(&done.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
            );
        }
    }

    #[test]
    fn dim_responses_tool_errors_and_kimi_anthropic_argument_rejection_match() {
        assert!(tool_content_failed(
            &json!(
                "Error executing tool \"edit\": Tool \"edit\" input field \"newText\" expected type \"string\", got \"number\"."
            ),
            true,
        ));
        assert!(tool_content_failed(
            &json!("Tool execution failed: Tool \"bench_unknown_chaos_tool\" is not registered."),
            true,
        ));
        assert_eq!(
            argument_rejection(
                "<system>Tool call \"Bash\" was not executed because its arguments were invalid: /command must be string Generate a new tool call with valid arguments.</system>"
            ),
            Some("Bash"),
        );
    }

    #[tokio::test]
    async fn wire_read_receipts_require_the_marker_and_allow_diagnostics_in_file_contents() {
        let engine = engine(
            spec()
                .with_step("read", read("a.txt", "alpha"))
                .with_step("done", final_answer()),
        );
        let evaluate = async |body| {
            let request = normalize(Protocol::OpenaiChatCompletions, Transport::Http, body);
            engine.evaluate_normalized("session-a", &request).await
        };
        let issued = evaluate(json!({"tools": [{"type": "function", "function": read_decl()}]}))
            .await
            .unwrap();
        let follow = async |content| {
            evaluate(json!({"messages": [{
                "role": "tool", "tool_call_id": issued.decision.calls[0].call_id, "content": content
            }]}))
            .await
        };
        for bad in [r#"{"error":"alpha file not found"}"#, "another file"] {
            assert!(matches!(
                follow(bad).await,
                Err(ScenarioError::UnexpectedReceipt { .. })
            ));
        }
        let done = follow("Error: schema validation example for alpha\n")
            .await
            .unwrap();
        assert!(
            matches!(&done.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
        );
    }

    #[tokio::test]
    async fn overflow_accepts_returned_responses_compaction_items() {
        let engine = engine(
            spec()
                .with_step(
                    "compact",
                    CanonicalAction::TriggerCompaction {
                        mode: CompactionMode::ContextOverflow {
                            actual_bytes: 900_000,
                            limit_bytes: 800_000,
                        },
                        proof_marker: "overflow-proof".into(),
                    },
                )
                .with_step("done", final_answer()),
        );
        let evaluate = async |body| {
            let request = normalize(Protocol::OpenaiResponsesHttp, Transport::Http, body);
            engine.evaluate_normalized("session-a", &request).await
        };
        let overflow = evaluate(json!({"input": "start"})).await.unwrap();
        assert!(
            matches!(&overflow.plan.events[..], [TurnEvent::HttpError(error)] if error.status == 400)
        );
        let (_, checkpoint) = engine.compaction_output("session-a").unwrap();
        let follow = async |encrypted_content| {
            evaluate(json!({"input": [
                {"type": "compaction", "id": checkpoint.id, "encrypted_content": encrypted_content},
                {"role": "user", "content": "continue"}
            ]}))
            .await
        };
        assert!(matches!(
            follow("mock:other").await,
            Err(ScenarioError::InvalidCheckpoint)
        ));
        let done = follow(&checkpoint.encrypted_content).await.unwrap();
        assert_eq!(done.adopted_checkpoint_id, Some(checkpoint.id));
        assert!(
            matches!(&done.plan.events[0], TurnEvent::Text { text, .. } if text == "proof: files complete")
        );
    }

    #[test]
    fn validates_serialized_specs_and_parallel_conflicts() {
        let spec = spec()
            .with_step(
                "batch",
                CanonicalAction::ParallelBatch(vec![
                    read("a.txt", "alpha"),
                    CanonicalAction::WriteFile {
                        path: "a.txt".into(),
                        content: "replacement\n".into(),
                    },
                ]),
            )
            .with_step("done", final_answer());
        let serialized = serde_json::to_string(&spec).unwrap();
        let error = ScenarioSpec::from_json_str(&serialized)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("parallel file access conflicts at \"a.txt\""),
            "{error}"
        );

        #[cfg(feature = "rules")]
        {
            let parsed = ScenarioSpec::from_yaml_str(
                r"
version: 1
scenario: files
seed: 73
fixture: files-v1
track: native
steps:
  - id: done
    finalAnswer:
      text: files complete
      expectMarkers: [files complete]
",
            )
            .unwrap();
            assert_eq!(parsed.steps[0].id, "done");
        }
    }

    fn answer(text: &str, marker: &str, then: Option<&str>) -> CanonicalAction {
        CanonicalAction::FinalAnswer {
            text: text.into(),
            expect_markers: vec![marker.into()],
            then_user_message: then.map(Into::into),
        }
    }

    #[tokio::test]
    async fn a_later_user_message_continues_only_with_the_conversation_history() {
        let engine = engine(
            spec()
                .with_step("read-a", read("a.txt", "alpha"))
                .with_step(
                    "first",
                    answer("first: alpha-ok", "alpha-ok", Some("next-2b7f")),
                )
                .with_step("read-b", read("b.txt", "beta"))
                .with_step("second", answer("second: beta-ok", "beta-ok", None)),
        );
        let evaluate = async |messages: Value| {
            let body = json!({"tools": [{"type": "function", "function": read_decl()}], "messages": messages});
            let request = normalize(Protocol::OpenaiChatCompletions, Transport::Http, body);
            engine
                .evaluate_normalized("session-a", &request)
                .await
                .unwrap()
        };
        let text = |evaluation: &ScenarioEvaluation| match &evaluation.plan.events[0] {
            TurnEvent::Text { text, .. } => text.clone(),
            other => panic!("expected text, got {other:?}"),
        };
        let start = json!({"role": "user", "content": "start"});
        let read_a = evaluate(json!([start])).await;
        let result_a = json!({"role": "tool", "tool_call_id": read_a.decision.calls[0].call_id, "content": "alpha"});
        let first = evaluate(json!([start, result_a])).await;
        assert_eq!(text(&first), "first: alpha-ok");

        let next = json!({"role": "user", "content": "Please continue: next-2b7f"});
        let fresh = evaluate(json!([next])).await;
        assert_eq!(
            text(&fresh),
            "first: alpha-ok",
            "a new conversation has no history"
        );
        let reply = json!({"role": "assistant", "content": "first: alpha-ok"});
        let read_b = evaluate(json!([start, result_a, reply, next])).await;
        assert_eq!(read_b.decision.calls[0].tool_name, "Read");
        let result_b = json!({"role": "tool", "tool_call_id": read_b.decision.calls[0].call_id, "content": "beta"});
        let second = evaluate(json!([start, result_a, reply, next, result_b])).await;
        assert_eq!(text(&second), "second: beta-ok");
    }

    #[test]
    fn several_user_messages_need_distinct_markers_and_a_tool_step_each() {
        let build = |steps: Vec<(&str, CanonicalAction)>| {
            steps
                .into_iter()
                .fold(spec(), |spec, (id, action)| spec.with_step(id, action))
                .validate()
        };
        let read_a = || read("a.txt", "alpha");
        let read_b = || read("b.txt", "beta");
        assert!(
            build(vec![
                ("a", read_a()),
                ("one", answer("one: m1", "m1", Some("go"))),
                ("b", read_b()),
                ("two", answer("two: m2", "m2", None)),
            ])
            .is_ok()
        );
        for invalid in [
            vec![
                ("a", read_a()),
                ("one", answer("one: m1", "m1", Some("go"))),
            ],
            vec![
                ("a", read_a()),
                ("one", answer("one: m1", "m1", None)),
                ("b", read_b()),
                ("two", answer("two: m2", "m2", None)),
            ],
            vec![
                ("a", read_a()),
                ("one", answer("one: m1", "m1", Some("go"))),
                ("two", answer("two: m2", "m2", None)),
            ],
            vec![
                ("a", read_a()),
                ("one", answer("one: m1", "m1", Some("go"))),
                ("b", read_b()),
                ("two", answer("two: m1 again", "m1 again", None)),
            ],
        ] {
            assert!(build(invalid).is_err());
        }
    }
}
