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
pub use maka_agent_facts::{duplex::Bootstrap, durable::CallSpeaker};
use maka_agent_ports::model::{Connect, Frame, Socket, Transport};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};
use tokio_util::sync::CancellationToken;

pub mod gemini_live;
pub mod minicpm_omni_fc;
pub mod openai_live;
pub mod openai_realtime;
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
pub struct RealtimeCapabilities {
    pub input_hz: u32,
    pub encoding: Audio,
    pub output_hz: u32,
    pub unit_samples: Option<usize>,
    pub vision: Vision,
    pub context: ContextSupport,
    pub user_endpoint: bool,
    pub emits_user_transcript: bool,
    pub silence_interval: Option<Duration>,
}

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

fn bootstrap_text(b: &Bootstrap) -> String {
    [&b.pinned, &b.digest]
        .into_iter()
        .chain(&b.recent)
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct Media {
    pub audio: Vec<u8>,
    pub jpeg: Option<Vec<u8>>,
    pub force_listen: bool,
}
pub enum Context {
    Background(String),
    UserEndpoint {
        through_ms: u64,
    },
    RollWindow(Bootstrap),
    ToolResult {
        id: String,
        text: String,
        is_error: bool,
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
    BakaAudio { bytes: Vec<u8>, output: Output },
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
        listen: bool,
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
}

#[derive(Default)]
pub struct Batch {
    pub send: Vec<Value>,
    pub events: Vec<Event>,
    pub reconnect: Option<Value>,
    pub wait_for_eof: bool,
}
impl Batch {
    fn send(frame: Value) -> Self {
        Self {
            send: vec![frame],
            ..Self::default()
        }
    }
    fn event(event: Event) -> Self {
        Self {
            events: vec![event],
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
}

pub enum Input {
    Close,
    Media(Media),
    Context(Context),
    Playout(Playout),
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
fn audio(value: &Value, key: &str, width: usize) -> Result<Vec<u8>, String> {
    let bytes = STANDARD
        .decode(field(value, key)?)
        .map_err(|e| e.to_string())?;
    if !bytes.len().is_multiple_of(width) {
        return Err("unaligned PCM frame".into());
    }
    Ok(bytes)
}

async fn send(
    transport: &dyn Transport,
    socket: &Arc<dyn Socket>,
    message: Value,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
    transport
        .send_text(
            socket.clone(),
            Box::pin(futures_util::stream::once(async move { Ok(bytes.into()) })),
        )
        .await
        .map_err(|e| e.to_string())
}

pub struct Session {
    pub connect: Connect,
    pub adapter: Box<dyn RealtimeModelAdapter>,
    pub setup: Setup,
    pub input: mpsc::Receiver<Input>,
    pub events: mpsc::Sender<Event>,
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
        run(&transport, session, stop).await
    }
}

// A burst of reliable tool requests must not grow with the lifetime of a stalled consumer.
const MAX_PENDING: usize = 32;

fn publish(
    events: &mpsc::Sender<Event>,
    pending: &mut VecDeque<Event>,
    event: Event,
) -> Result<(), String> {
    if let Event::Transcript(
        TranscriptEvent::Updated { id, .. } | TranscriptEvent::Finalized { id, .. },
    ) = &event
    {
        pending.retain(
            |e| !matches!(e,Event::Transcript(TranscriptEvent::Updated{id:old,..}) if old==id),
        );
    }
    if matches!(event, Event::ActivityHint(ActivityHint::Status(_))) {
        pending.retain(|e| !matches!(e, Event::ActivityHint(ActivityHint::Status(_))));
    }
    if matches!(event, Event::StopAudio) {
        pending.retain(|e| {
            !matches!(
                e,
                Event::StopAudio
                    | Event::Transcript(TranscriptEvent::Updated {
                        speaker: CallSpeaker::Baka,
                        ..
                    })
            )
        });
        pending.push_front(event);
    } else {
        pending.push_back(event);
    }
    if pending.len() == MAX_PENDING
        && let Some(i) = pending.iter().position(|e| {
            matches!(
                e,
                Event::Transcript(TranscriptEvent::Updated { .. })
                    | Event::ActivityHint(ActivityHint::Status(_))
            )
        })
    {
        pending.remove(i);
    }
    while !pending.is_empty() {
        match events.try_reserve() {
            Ok(permit) => permit.send(pending.pop_front().unwrap()),
            Err(mpsc::error::TrySendError::Full(_)) => break,
            Err(mpsc::error::TrySendError::Closed(_)) => return Err("live consumer closed".into()),
        }
    }
    Ok(())
}

async fn run(
    transport: &crate::network::Call,
    session: Session,
    stop: CancellationToken,
) -> Result<(), String> {
    let Session {
        connect,
        mut adapter,
        setup,
        mut input,
        events,
    } = session;
    let first = adapter.open(setup)?;
    let mut socket = None;
    let drive = async {
        let caps = adapter.capabilities();
        let mut last = Instant::now();
        let mut closing = None;
        let mut pending = VecDeque::with_capacity(MAX_PENDING);
        let mut init = first;
        'connect: loop {
            transport
                .authorize_send(&stop)
                .await
                .map_err(|e| e.to_string())?;
            socket = Some(
                transport
                    .connect(connect.clone())
                    .await
                    .map_err(|e| e.to_string())?,
            );
            let ws = socket.as_ref().expect("connected");
            send(transport, ws, init).await?;
            let mut batch = Batch::default();
            loop {
                while pending.len() < MAX_PENDING
                    && let Some(event) = batch.events.pop()
                {
                    if let Event::BakaAudio { ref output, .. } = event {
                        if pending.is_empty() && events.capacity() > 0 {
                            events
                                .try_send(event)
                                .map_err(|_| "live audio consumer closed")?;
                        } else {
                            // A gap invalidates any subsequent claim of continuous playback.
                            let cut = adapter.report_playout(Playout {
                                output: output.clone(),
                                transcript_id: None,
                                from_ms: 0,
                                through_ms: 0,
                                state: Playback::Interrupted,
                            });
                            for frame in cut.send {
                                send(transport, ws, frame).await?;
                            }
                            batch.events.extend(cut.events.into_iter().rev());
                        }
                        continue;
                    }
                    let closed = matches!(event, Event::Closed(_));
                    publish(&events, &mut pending, event)?;
                    if closed {
                        break 'connect;
                    }
                }
                if batch.events.is_empty()
                    && let Some(frame) = batch.reconnect.take()
                {
                    if closing.is_some() {
                        break 'connect;
                    }
                    if batch.wait_for_eof {
                        while ws.receive().await.map_err(|e| e.to_string())?.is_some() {}
                    }
                    ws.close().await.map_err(|e| e.to_string())?;
                    socket = None;
                    init = frame;
                    continue 'connect;
                }
                let ready = adapter.ready() && closing.is_none();
                let silence = caps.silence_interval.filter(|_| ready);
                let can_read = pending.len() < MAX_PENDING;
                batch = tokio::select! {
                    _ = events.closed() => return Err("live event consumer closed".into()),
                    _ = async { tokio::time::sleep_until(closing.unwrap()).await }, if closing.is_some() => {
                        return Err("Realtime model did not acknowledge session close".into());
                    }
                    permit = events.reserve(), if !pending.is_empty() => {
                        permit.map_err(|_| "live event consumer closed")?
                            .send(pending.pop_front().unwrap());
                        continue;
                    }
                    frame = ws.receive(), if can_read => {
                        let frame = match frame.map_err(|e| e.to_string())? {
                            Some(Frame::Text(text)) => serde_json::from_str(&text).map_err(|e| e.to_string())?,
                            Some(Frame::Binary(bytes)) => serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
                            None if closing.is_some() => {
                                publish(&events, &mut pending, Event::Closed("closed".into()))?;
                                break 'connect;
                            }
                            None => return Err("live socket closed without terminal event".into()),
                        };
                        let batch = adapter.receive(frame)?;
                        if !ready && adapter.ready() {
                            last = Instant::now();
                        }
                        batch
                    }
                    command = input.recv(), if ready && can_read => {
                        let result = match command {
                            Some(Input::Media(media)) => adapter.push_media(media)
                                .inspect(|_| last = Instant::now()),
                            Some(Input::Context(update)) => adapter.append_context(update),
                            Some(Input::Playout(report)) => Ok(adapter.report_playout(report)),
                            Some(Input::Close) | None => {
                                let Some(frame) = adapter.close() else {
                                    break 'connect;
                                };
                                closing = Some(Instant::now() + Duration::from_secs(2));
                                Ok(Batch::send(frame))
                            }
                        };
                        result.unwrap_or_else(|message| {
                            Batch::event(Event::ActivityHint(ActivityHint::Rejected(message)))
                        })
                    }
                    interval = async {
                        let interval = silence.expect("enabled silence clock");
                        tokio::time::sleep_until(last + interval).await;
                        interval
                    }, if silence.is_some() => {
                        let samples = caps.input_hz as usize * interval.as_millis() as usize / 1000;
                        let width = match caps.encoding {
                            Audio::Float32 => 4,
                            Audio::Pcm16 => 2,
                        };
                        last = Instant::now();
                        let quiet=adapter.push_media(Media {
                            audio: vec![0; samples * width],
                            jpeg: None,
                            force_listen: false,
                        })?;
                        for frame in quiet.send {send(transport,ws,frame).await?;}
                        continue;
                    }
                };
                for frame in batch.send.drain(..) {
                    send(transport, ws, frame).await?;
                }
                // Keep only the unread suffix of this frame while the reliable queue is full.
                batch.events.reverse();
            }
        }
        for event in pending {
            events
                .send(event)
                .await
                .map_err(|_| "live event consumer closed")?;
        }
        Ok(())
    };
    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Ok(()),
        result = drive => result,
    };
    if let Some(ws) = socket {
        ws.close().await.map_err(|e| e.to_string())?;
    }
    result
}
