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
use crate::ToolDefinition;
use base64::{Engine as _, engine::general_purpose::STANDARD};
pub use maka_agent_facts::{
    duplex::{Bootstrap, FcTurnState},
    durable::CallSpeaker,
};
use maka_agent_ports::model::Connect;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub mod gemini_live;
pub mod minicpm_omni_fc;
pub mod openai_live;
pub mod openai_realtime;
mod supervisor;
pub use maka_agent_facts::duplex::RealtimeProtocol;

pub fn adapter(protocol: RealtimeProtocol, screen: bool) -> Box<dyn RealtimeModelAdapter> {
    use minicpm_omni_fc::{InputMode, MiniCpmOmniFc};
    match protocol {
        RealtimeProtocol::OpenaiLive => Box::<openai_live::OpenAiLive>::default(),
        RealtimeProtocol::OpenaiRealtime => Box::<openai_realtime::OpenAiRealtime>::default(),
        RealtimeProtocol::GeminiLive => Box::<gemini_live::GeminiLive>::default(),
        RealtimeProtocol::Minicpm => Box::new(MiniCpmOmniFc::new(if screen {
            InputMode::Omni
        } else {
            InputMode::Audio
        })),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextSupport {
    StandaloneEvent,
    Delegation,
    ToolResultOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audio {
    Float32,
    Pcm16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vision {
    RequiredJpegPerUnit,
    OptionalJpeg,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowPolicy {
    /// Server manages the conversation context window natively.
    ServerManaged,
    /// Server slides/truncates context natively (e.g. retention_ratio).
    ServerSliding,
    /// Client rotates the session window when context approaches capacity.
    ClientRoll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSpec {
    pub policy: WindowPolicy,
    /// Maximum connection lifetime before proactive rotation, if enforced by the protocol.
    pub max_session_age: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealtimeCapabilities {
    pub input_hz: u32,
    pub encoding: Audio,
    pub output_hz: u32,
    pub unit_samples: Option<usize>,
    pub vision: Vision,
    pub context: ContextSupport,
    pub user_endpoint: bool,
    pub emits_user_transcript: bool,
    pub user_text: bool,
    pub silence_interval: Option<Duration>,
    pub window: WindowSpec,
    pub session_relative_clock: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryMode {
    /// Reattach to an existing server-side session/interaction without rebuilding context.
    Reattach,
    /// Open a fresh session seeded with Continuity Bootstrap.
    Rebuild,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleSignal {
    /// Observed context token usage and optional authoritative server limit.
    ContextUsage {
        used_tokens: u32,
        limit_tokens: Option<u32>,
    },
    /// Server requested graceful draining/reconnection before closing the socket.
    Draining { recovery: RecoveryMode },
    /// Recoverable session termination or context overflow.
    Recoverable {
        recovery: RecoveryMode,
        reason: String,
        /// Optional authoritative server limit reported in structured diagnostics.
        wire_limit_tokens: Option<u32>,
        /// True when the server must close the old socket (EOF) to release its slot before reconnecting.
        wait_for_eof: bool,
    },
    /// Adapter finished draining in-flight turns/tools and is ready to close/rotate.
    Drained,
}

#[derive(Clone)]
pub struct Setup {
    pub interrupt: tokio::sync::watch::Sender<u64>,
    pub model: String,
    pub system: String,
    pub tools: Vec<ToolDefinition>,
    pub bootstrap: Bootstrap,
}

impl Setup {
    fn context(&self) -> String {
        bootstrap_text(&self.bootstrap)
    }
}

pub fn bootstrap_text(b: &Bootstrap) -> String {
    let mut sections = Vec::new();
    if !b.framing.trim().is_empty() {
        sections.push(b.framing.trim().to_owned());
    }
    if !b.pinned.trim().is_empty() {
        sections.push(b.pinned.trim().to_owned());
    }
    if !b.receipts.is_empty() {
        let lines: Vec<&str> = b
            .receipts
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !lines.is_empty() {
            sections.push(format!(
                "[Completed Actions - ALREADY COMPLETED, do not repeat]\n{}",
                lines.join("\n")
            ));
        }
    }
    if !b.digest.trim().is_empty() {
        sections.push(format!("[Earlier Call Summary]\n{}", b.digest.trim()));
    }
    if !b.recent.is_empty() {
        let lines: Vec<&str> = b
            .recent
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !lines.is_empty() {
            sections.push(format!(
                "[Recent Conversation - Verbatim]\n{}",
                lines.join("\n")
            ));
        }
    }
    sections.join("\n\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RollBudget {
    /// Known effective context limit (from wire, catalog/config, or self-calibration).
    pub effective_limit_tokens: Option<u32>,
    /// True when the prior rebuild immediately hit context_full, requesting tighter tail budget.
    pub tighten: bool,
}

pub type ContinuityFuture = Pin<Box<dyn Future<Output = Result<Bootstrap, String>> + Send>>;

pub trait ContinuitySource: Send + Sync {
    /// Trigger asynchronous background pre-warming of LiveDigestCache without blocking media.
    fn prewarm(&self, effective_limit_tokens: Option<u32>);
    /// Produce the latest Continuity Bootstrap after in-flight transcripts and tools have drained.
    fn rebuild_bootstrap(&self, budget: RollBudget) -> ContinuityFuture;
}

pub struct Media {
    pub audio: Vec<u8>,
    pub jpeg: Option<Vec<u8>>,
    pub force_listen: bool,
}

pub enum Context {
    Background(String),
    UserText(String),
    UserEndpoint {
        through_ms: u64,
    },
    ToolResult {
        id: String,
        text: String,
        is_error: bool,
        background: Option<String>,
    },
    Thinking {
        id: String,
        text: String,
    },
    Commentary {
        id: String,
        text: String,
    },
}

pub use maka_agent_facts::duplex::{Output, Playback, Playout};

#[derive(Debug, PartialEq)]
pub enum ActionRequest {
    ToolCall {
        interrupt: u64,
        id: String,
        name: String,
        arguments: Value,
    },
    Delegation {
        id: String,
        offset_ms: u64,
        message: Option<String>,
    },
}

#[derive(Debug, PartialEq)]
pub enum TranscriptEvent {
    /// Full current caption for this ID, including any replaceable interim suffix.
    Updated {
        id: String,
        speaker: CallSpeaker,
        text: String,
    },
    Finalized {
        id: String,
        speaker: CallSpeaker,
        start_ms: Option<u64>,
        text: String,
        interrupted: bool,
    },
}

#[derive(Debug, PartialEq)]
pub enum Event {
    BakaAudio {
        bytes: Vec<u8>,
        output: Output,
    },
    SpeakClause {
        id: String,
        output: Output,
        text: String,
    },
    StopAudio,
    Transcript(TranscriptEvent),
    Action(ActionRequest),
    ActivityHint(ActivityHint),
    Closed(String),
}

#[derive(Debug, PartialEq)]
pub enum ActivityHint {
    Ready,
    Status(String),
    Rejected(String),
    FcDecision {
        unit: u64,
        state: FcTurnState,
    },
    AwaitPlayout {
        id: String,
        output: Output,
    },
    UnitStarted {
        unit: u64,
        standalone_events: Vec<Value>,
        tool_events: Vec<Value>,
    },
    /// Internal FIFO sync marker emitted after an epoch finishes draining and flushing transcripts.
    EpochDrained {
        epoch: u64,
    },
}

#[derive(Default)]
pub struct Batch {
    pub send: Vec<Value>,
    pub events: Vec<Event>,
    pub signals: Vec<LifecycleSignal>,
}

impl Batch {
    pub(crate) fn send(frame: Value) -> Self {
        Self {
            send: vec![frame],
            ..Self::default()
        }
    }

    pub(crate) fn event(event: Event) -> Self {
        Self {
            events: vec![event],
            ..Self::default()
        }
    }

    pub fn lifecycle(signal: LifecycleSignal) -> Self {
        Self {
            signals: vec![signal],
            ..Self::default()
        }
    }
}

pub trait RealtimeModelAdapter: Send {
    fn capabilities(&self) -> RealtimeCapabilities;
    fn open(&mut self, setup: Setup) -> Result<Value, String>;
    fn push_media(&mut self, media: Media) -> Result<Batch, String>;
    fn append_context(&mut self, context: Context) -> Result<Batch, String>;
    fn report_playout(&mut self, playout: Playout) -> Batch;
    fn receive(&mut self, frame: Value) -> Result<Batch, String>;
    fn ready(&self) -> bool;
    fn close(&self) -> Option<Value>;

    fn reattach(&mut self) -> Result<Option<Value>, String> {
        Ok(None)
    }

    fn begin_drain(&mut self) -> Result<Batch, String> {
        Ok(Batch::lifecycle(LifecycleSignal::Drained))
    }
}

pub enum Input {
    Close,
    Media(Media),
    Context(Context),
    Playout(Playout),
    UserUtterance { text: String, start_ms: u64 },
    CancelSpeech,
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("missing string {key}"))
}

fn number(value: &Value, key: &str) -> Result<u64, String> {
    value[key]
        .as_u64()
        .ok_or_else(|| format!("missing integer {key}"))
}

fn positive_u32(value: Option<&Value>) -> Option<u32> {
    value
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .and_then(|n| u32::try_from(n).ok())
}

fn audio(value: &Value, key: &str, width: usize) -> Result<Vec<u8>, String> {
    let bytes = STANDARD
        .decode(field(value, key)?)
        .map_err(|e| e.to_string())?;
    if !bytes.len().is_multiple_of(width) {
        return Err("unaligned PCM frame".into());
    }
    Ok(bytes)
}

pub struct Session {
    pub connect: Connect,
    pub adapter: Box<dyn RealtimeModelAdapter>,
    pub setup: Setup,
    pub input: mpsc::Receiver<Input>,
    pub events: mpsc::Sender<Event>,
    /// Explicitly configured context limit from model catalog or connection settings (never guessed).
    pub configured_limit_tokens: Option<u32>,
    /// Optional continuity source for background digest prewarm and post-drain Bootstrap rebuilds.
    pub continuity: Option<Arc<dyn ContinuitySource>>,
}

impl crate::ModelExecutor {
    pub async fn run_realtime(
        &self,
        policy: &maka_network::Policy,
        authorize: crate::SendAuthorization,
        session: Session,
        stop: CancellationToken,
    ) -> Result<(), String> {
        let transport = crate::network::Call {
            transport: self.networks.get(policy).map_err(|e| e.to_string())?,
            cancellation: stop.clone(),
            source: None,
            authorize: Some(authorize),
            events: None,
        };
        supervisor::run(&transport, session, stop).await
    }
}
