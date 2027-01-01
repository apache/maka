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
pub mod cascade;
pub use cascade::{CascadeDevice, CascadeMicFrame};

use super::{AGENT, ApplicationClient, ApplicationHost, Owner, permission_settings};
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_agent_api::contract::{
    RealtimeCallMode, RealtimeCommand as Command, RealtimePush, RealtimeStart,
    RealtimeUpdate as Update,
};
use maka_app_client::{Subscription, SubscriptionEvent};
use maka_model::duplex::{
    ActivityHint, Context, ContextSupport, Event, Input, RealtimeCapabilities, RealtimeProtocol,
    Vision, adapter,
};
use serde_json::{Value, json};
use std::{
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub enum UserSpeech {
    Started { turn_id: u64 },
    Audio { turn_id: u64, wav: Vec<u8> },
}

pub struct DeviceSession {
    pub caps: RealtimeCapabilities,
    pub test: bool,
    pub screen: bool,
    pub muted: watch::Receiver<bool>,
    pub stop: CancellationToken,
    pub events: mpsc::Receiver<Event>,
    pub input: mpsc::Sender<Input>,
    pub user_speech: Option<mpsc::Sender<UserSpeech>>,
    pub cascade: Option<CascadeDevice>,
    pub interrupt: watch::Sender<u64>,
    pub meter: watch::Sender<(f32, bool)>,
}

pub type DeviceRunner =
    fn(DeviceSession) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

pub(super) fn cascade_supported() -> bool {
    cascade::is_cascade_supported()
}

pub(super) fn tts_voices() -> Vec<Value> {
    cascade::list_system_tts_voices()
        .into_iter()
        .map(|voice| json!(voice))
        .collect()
}

pub(super) fn capabilities() -> Value {
    use RealtimeProtocol::*;
    let mut all = json!({});
    for protocol in [OpenaiLive, OpenaiRealtime, GeminiLive, Minicpm] {
        let c = adapter(protocol, true).capabilities();
        all[protocol.id()] = json!({"vision":c.vision!=Vision::None,"tools":c.context!=ContextSupport::Delegation,"userText":c.user_text,"defaultModel":protocol.default_model()});
    }
    all
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EndpointPreviewInput {
    base_url: String,
    backend: RealtimeProtocol,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    screen: bool,
    #[serde(default)]
    endpoint: Option<String>,
}

pub(super) fn resolve_endpoint(input: Value) -> Result<String, String> {
    let parsed: EndpointPreviewInput =
        serde_json::from_value(input).map_err(|error| error.to_string())?;
    let model = parsed
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| parsed.backend.default_model());
    maka_agent_facts::duplex::resolve_realtime_endpoint(
        &parsed.base_url,
        parsed.backend,
        model,
        parsed.screen,
        parsed.endpoint.as_deref(),
    )
}

#[derive(Default)]
pub(super) struct Controller {
    run: OnceLock<DeviceRunner>,
    slot: Arc<Mutex<Slot>>,
}

#[derive(Default)]
struct Slot {
    active: Option<Active>,
    updates: Option<Arc<tokio::sync::Mutex<watch::Receiver<Snapshot>>>>,
}

struct Active {
    stop: CancellationToken,
    mute: watch::Sender<bool>,
    call: Arc<OnceLock<(Uuid, bool)>>,
    done: CancellationToken,
}

struct CallTask {
    slot: Arc<Mutex<Slot>>,
    state: watch::Sender<Snapshot>,
    call: Arc<OnceLock<(Uuid, bool)>>,
    result: Option<Result<(), String>>,
}

impl Drop for CallTask {
    fn drop(&mut self) {
        let mut slot = self.slot.lock().unwrap();
        let active = slot.active.take().expect("call owns the active slot");
        active.stop.cancel();
        let result = self
            .result
            .take()
            .unwrap_or_else(|| Err("Realtime task exited".into()));
        self.state.send_modify(|state| state.finish(result));
        active.done.cancel();
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    phase: &'static str,
    level: f32,
    latency_ms: Option<u64>,
    screen: bool,
    user_text: bool,
    caption: String,
    error: Option<String>,
}

impl Snapshot {
    fn finish(&mut self, result: Result<(), String>) {
        self.error = result.err();
        self.phase = if self.error.is_some() {
            "error"
        } else {
            "idle"
        };
        if self.error.is_some() {
            self.latency_ms = None;
        }
        self.caption.clear();
        self.level = 0.;
        self.screen = false;
        self.user_text = false;
    }
}

pub(super) fn desktop(host: &ApplicationHost) -> Result<Arc<Owner>, String> {
    if !matches!(host.client, ApplicationClient::Root) || host.owner.realtime.run.get().is_none() {
        return Err("Realtime audio requires the local desktop".into());
    }
    Ok(host.owner.clone())
}

impl Controller {
    pub(super) fn attach(&self, run: DeviceRunner) {
        assert!(self.run.set(run).is_ok())
    }
    fn begin(
        &self,
        stop: CancellationToken,
        mute: watch::Sender<bool>,
    ) -> Result<CallTask, String> {
        let mut slot = self.slot.lock().unwrap();
        if slot.active.is_some() {
            return Err("Call already active".into());
        }
        let (state, rx) = watch::channel(Snapshot {
            phase: "connecting",
            level: 0.,
            latency_ms: None,
            screen: false,
            user_text: false,
            caption: String::new(),
            error: None,
        });
        let call = Arc::new(OnceLock::new());
        slot.updates = Some(Arc::new(tokio::sync::Mutex::new(rx)));
        slot.active = Some(Active {
            stop,
            mute,
            call: call.clone(),
            done: CancellationToken::new(),
        });
        Ok(CallTask {
            slot: self.slot.clone(),
            state,
            call,
            result: None,
        })
    }

    pub(super) async fn stop(&self) {
        let done = {
            let slot = self.slot.lock().unwrap();
            let Some(active) = &slot.active else { return };
            active.stop.cancel();
            active.done.clone()
        };
        done.cancelled().await;
    }

    pub(super) fn mute(&self, muted: bool) -> Result<(), String> {
        self.slot
            .lock()
            .unwrap()
            .active
            .as_ref()
            .ok_or("No active call")?
            .mute
            .send(muted)
            .map_err(|_| "Call has ended".into())
    }

    pub(super) async fn send_text(&self, owner: &Owner, text: String) -> Result<(), String> {
        let (id, user_text, stop) = {
            let slot = self.slot.lock().unwrap();
            let active = slot.active.as_ref().ok_or("No active call")?;
            let &(id, user_text) = active.call.get().ok_or("Call is still connecting")?;
            (id, user_text, active.stop.clone())
        };
        if stop.is_cancelled() {
            return Err("Call has ended".into());
        }
        if !user_text {
            return Err("Realtime model does not support text input".into());
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Message is empty".into());
        }
        owner
            .client()
            .query(
                AGENT,
                "realtimePush",
                json!(RealtimePush {
                    id,
                    command: Command::Text {
                        text: trimmed.to_owned(),
                    },
                }),
            )
            .await?;
        Ok(())
    }

    pub(super) async fn next(&self) -> Result<Value, String> {
        let updates = self
            .slot
            .lock()
            .unwrap()
            .updates
            .clone()
            .ok_or("No active call")?;
        let mut rx = updates.lock().await;
        if rx.changed().await.is_err() {
            return Err("Realtime task exited".into());
        }
        serde_json::to_value(&*rx.borrow_and_update()).map_err(|e| e.to_string())
    }
}

pub(super) fn start(owner: &Arc<Owner>, value: Value) -> Result<(), String> {
    #[derive(serde::Deserialize)]
    struct Start {
        config: RealtimeStart,
        muted: bool,
    }
    let Start { config, muted } = serde_json::from_value(value).map_err(|e| e.to_string())?;
    let (mute, muted) = watch::channel(muted);
    let stop = owner.stopping.child_token();
    let mut task = owner.realtime.begin(stop.clone(), mute)?;
    let desktop = owner.clone();
    owner.spawn(async move {
        task.result = Some(run(&desktop, config, muted, stop, &task.state, &task.call).await);
        drop(task);
    })?;
    Ok(())
}

async fn read(subscription: &Subscription) -> Result<Update, String> {
    let value = match subscription.next().await? {
        Some(SubscriptionEvent::Item(v) | SubscriptionEvent::Finished(v)) => v,
        None => return Err("Realtime subscription ended unexpectedly".into()),
    };
    serde_json::from_value(value).map_err(|e| e.to_string())
}

const SETUP_LIMIT: Duration = Duration::from_secs(30);
const CLOSE_LIMIT: Duration = Duration::from_secs(4);

async fn close_after<T>(sub: &Subscription, result: Result<T, String>) -> Result<T, String> {
    match (result, sub.close().await) {
        (result, Ok(())) => result,
        (Err(error), Err(cleanup)) => Err(format!("{error}. Subscription cleanup: {cleanup}")),
        (Ok(_), Err(error)) => Err(error),
    }
}

async fn connect(
    owner: &Owner,
    config: &RealtimeStart,
    stop: &CancellationToken,
) -> Result<Option<(Subscription, Uuid, u64, bool, bool)>, String> {
    let deadline = tokio::time::Instant::now() + SETUP_LIMIT;
    let open = async {
        let begin = Instant::now();
        let sub = owner
            .client()
            .subscribe(AGENT, "realtimeCall", json!(config))
            .await?;
        Ok::<_, String>((sub, begin))
    };
    let (sub, begin) = tokio::select! {
        biased;
        _ = stop.cancelled() => return Ok(None),
        result = tokio::time::timeout_at(deadline, open) => result.map_err(|_| "Realtime setup timed out")??,
    };
    let handshake = async {
        let Update::Ready {
            id,
            sidecar_user_transcript,
            user_text,
        } = read(&sub).await?
        else {
            return Err("Realtime service did not complete setup".into());
        };
        let ms = begin.elapsed().as_millis() as u64;
        if config.test && !matches!(read(&sub).await?, Update::Closed) {
            return Err("Unexpected probe response".into());
        }
        Ok((id, ms, sidecar_user_transcript, user_text))
    };
    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Ok(None),
        result = tokio::time::timeout_at(deadline, handshake) =>
            result.unwrap_or_else(|_| Err("Realtime setup timed out".into())).map(Some),
    };
    match result {
        Ok(Some((id, ms, sidecar, user_text))) => Ok(Some((sub, id, ms, sidecar, user_text))),
        Ok(None) => close_after(&sub, Ok(None)).await,
        Err(error) => close_after(&sub, Err(error)).await,
    }
}

async fn run(
    owner: &Owner,
    config: RealtimeStart,
    muted: watch::Receiver<bool>,
    stop: CancellationToken,
    state: &watch::Sender<Snapshot>,
    call: &OnceLock<(Uuid, bool)>,
) -> Result<(), String> {
    let is_cascade = config.mode == RealtimeCallMode::Cascade;
    if is_cascade && !cascade::is_cascade_supported() {
        return Err("Local voice pipeline is currently supported on macOS only".into());
    }
    let caps = match config.mode {
        RealtimeCallMode::Realtime => {
            let backend = config.backend.ok_or("Missing realtime protocol backend")?;
            adapter(backend, config.screen).capabilities()
        }
        RealtimeCallMode::Cascade => cascade::cascade_capabilities(),
    };
    let screen = !is_cascade && config.screen && !config.test && caps.vision != Vision::None;
    let client = owner.client();
    match permission_settings::dictation_microphone_status() {
        "notDetermined" => tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            result = permission_settings::desktop_action("request","microphone") => result?,
        },
        "granted" | "checkOnStart" => {}
        _ => return Err("Microphone access denied".into()),
    }
    let Some((sub, id, ms, sidecar_user_transcript, user_text)) =
        connect(owner, &config, &stop).await?
    else {
        return Ok(());
    };
    let call_epoch = Instant::now();
    if !config.test {
        let _ = call.set((id, user_text));
    }
    state.send_modify(|s| {
        s.latency_ms = Some(ms);
        s.screen = screen;
        s.user_text = !config.test && user_text;
        s.phase = "listening"
    });
    let (event_tx, events) = mpsc::channel(32);
    let (input, mut incoming) = mpsc::channel(32);
    let (user_speech, speech_rx) = if !is_cascade && sidecar_user_transcript && !config.test {
        let (tx, rx) = mpsc::channel(16);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };

    let (
        cascade_device,
        cascade_shared,
        cascade_stop_barge_tx,
        mut cascade_control_rx,
        cascade_vad_setup,
        cascade_tts_setup,
    ) = if is_cascade && !config.test {
        // Load Silero ONNX Runtime / assets off the async executor.
        let (asr, tracker) = tokio::task::spawn_blocking(|| {
            let (asr, assets) = cascade::Qwen3CascadeAsr::from_default_assets()?;
            let (tracker, _vad_info) = cascade::build_cascade_vad(Some(&assets))?;
            Ok::<_, String>((asr, tracker))
        })
        .await
        .map_err(|err| format!("Cascade local speech initialization failed: {err}"))??;
        let shared = Arc::new(cascade::CascadeSharedState::new(stop.clone()));
        let (mic_tx, mic_rx) = mpsc::channel(64);
        let (barge_in_tx, barge_in_rx) = mpsc::channel(8);
        let (control_tx, control_rx) = mpsc::channel(32);
        let asr: Arc<dyn cascade::CascadeAsr> = Arc::new(asr);
        let voice_id = config
            .voice
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let asr_locale = config
            .locale
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let tts: Arc<dyn cascade::CascadeTts> = Arc::new(cascade::SystemCascadeTts {
            voice_id,
            locale: asr_locale.clone(),
        });
        (
            Some(CascadeDevice {
                mic_frames: mic_tx,
                barge_in: barge_in_rx,
                suppressed_through_turn: shared.suppressed_turn_atomic(),
                highest_seen_turn: shared.highest_seen_turn_atomic(),
                backpressure: shared.backpressure(),
            }),
            Some(Arc::clone(&shared)),
            Some(barge_in_tx.clone()),
            Some(control_rx),
            Some((
                mic_rx,
                tracker,
                asr,
                Arc::clone(&shared),
                barge_in_tx,
                control_tx.clone(),
                call_epoch,
                asr_locale,
            )),
            Some((tts, shared, event_tx.clone(), control_tx)),
        )
    } else {
        (None, None, None, None, None, None)
    };

    let (interrupt, mut takeover) = watch::channel(0);
    let (meter, mut levels) = watch::channel((0., false));
    let devices = owner.realtime.run.get().unwrap()(DeviceSession {
        caps,
        test: config.test,
        screen,
        muted,
        stop: stop.clone(),
        events,
        input,
        user_speech,
        cascade: cascade_device,
        interrupt,
        meter,
    });
    let device = async {
        let result = devices.await;
        stop.cancel();
        result
    };
    let cascade_vad_asr = async {
        let Some((mic_rx, tracker, asr, shared, barge_in_tx, control_tx, call_epoch, asr_locale)) =
            cascade_vad_setup
        else {
            return Ok::<_, String>(());
        };
        let res = cascade::run_vad_asr_loop(
            mic_rx,
            tracker,
            asr,
            shared,
            barge_in_tx,
            control_tx,
            call_epoch,
            asr_locale,
            stop.clone(),
        )
        .await;
        if res.is_err() {
            stop.cancel();
        }
        res
    };
    let cascade_tts = async {
        let Some((tts, shared, event_tx, control_tx)) = cascade_tts_setup else {
            return Ok::<_, String>(());
        };
        let res = cascade::run_tts_loop(tts, shared, event_tx, control_tx, stop.clone()).await;
        if res.is_err() {
            stop.cancel();
        }
        res
    };
    let display = async {
        while levels.changed().await.is_ok() {
            let (level, speaking) = *levels.borrow_and_update();
            state.send_if_modified(|s| {
                let previous = (s.phase, s.level);
                s.level = level;
                if speaking {
                    s.phase = "speaking"
                } else if s.phase == "speaking" {
                    s.phase = "listening";
                    s.caption.clear();
                }
                previous != (s.phase, s.level)
            });
        }
    };
    let receive_shared = cascade_shared.clone();
    let receive = async {
        struct CloseClauseQueueGuard(Option<Arc<cascade::CascadeSharedState>>);
        impl Drop for CloseClauseQueueGuard {
            fn drop(&mut self) {
                if let Some(shared) = &self.0 {
                    shared.close_clause_queue();
                }
            }
        }
        let _close_queue = CloseClauseQueueGuard(receive_shared.clone());
        if config.test {
            tokio::select! {
                _ = stop.cancelled() => {}
                _ = tokio::time::sleep(Duration::from_secs(8)) => {}
            }
            stop.cancel();
            return Ok(());
        }
        loop {
            let event = match read(&sub).await? {
                Update::Audio { data, output } => Event::BakaAudio {
                    bytes: STANDARD.decode(data).map_err(|e| e.to_string())?,
                    output,
                },
                Update::SpeakClause { id, output, text } => {
                    if let Some(shared) = &receive_shared
                        && !stop.is_cancelled()
                    {
                        // Synchronously check/update turn watermarks and buffer without
                        // blocking `receive` under playout backpressure.
                        shared.enqueue_clause(cascade::ClauseJob { id, output, text });
                    }
                    continue;
                }
                Update::StopAudio => {
                    if let Some(shared) = &receive_shared {
                        let floor = shared.on_stop_audio();
                        if let Some(barge_tx) = &cascade_stop_barge_tx {
                            let _ = barge_tx.try_send(floor);
                        }
                    }
                    state.send_modify(|s| {
                        s.phase = "listening";
                        s.caption.clear();
                    });
                    Event::StopAudio
                }
                Update::FcDecision { unit, listen } => {
                    Event::ActivityHint(ActivityHint::FcDecision { unit, listen })
                }
                Update::AwaitPlayout { id, output } => {
                    if is_cascade {
                        // Cascade TTS worker emits AwaitPlayout strictly AFTER pushing each
                        // clause's full PCM so PlaybackQueue never sees out-of-order segments.
                        continue;
                    }
                    Event::ActivityHint(ActivityHint::AwaitPlayout { id, output })
                }
                Update::Caption { text, thinking } => {
                    if let Some(shared) = &receive_shared {
                        shared.set_thinking(thinking);
                    }
                    state.send_modify(|s| {
                        s.caption = text;
                        if s.phase != "speaking" {
                            s.phase = if thinking { "thinking" } else { "listening" }
                        }
                    });
                    continue;
                }
                Update::Closed => {
                    return if stop.is_cancelled() {
                        Ok(())
                    } else {
                        Err("Model ended the call".into())
                    };
                }
                Update::Ready { .. } => Event::ActivityHint(ActivityHint::Ready),
            };
            if !stop.is_cancelled() {
                event_tx
                    .send(event)
                    .await
                    .map_err(|_| "Audio device closed")?;
            }
        }
    };
    let post = |command| client.query(AGENT, "realtimePush", json!(RealtimePush { id, command }));
    let sidecar = async {
        let Some(mut rx) = speech_rx else {
            return;
        };
        loop {
            let event = tokio::select! {
                biased;
                _ = stop.cancelled() => break,
                event = rx.recv() => match event {
                    Some(event) => event,
                    None => break,
                },
            };
            let (turn_id, command) = match event {
                UserSpeech::Started { turn_id } => {
                    (turn_id, Command::UserSpeechStarted { turn_id })
                }
                UserSpeech::Audio { turn_id, wav } => {
                    let encoded = tokio::select! {
                        biased;
                        _ = stop.cancelled() => break,
                        res = tokio::task::spawn_blocking(move || STANDARD.encode(wav)) => res,
                    };
                    match encoded {
                        Ok(audio) => (turn_id, Command::UserSpeechAudio { turn_id, audio }),
                        Err(err) => (
                            turn_id,
                            Command::UserSpeechFailed {
                                turn_id,
                                reason: format!("Failed to encode user speech audio: {err}"),
                            },
                        ),
                    }
                }
            };
            let is_failure_report = matches!(command, Command::UserSpeechFailed { .. });
            let sent = tokio::select! {
                biased;
                _ = stop.cancelled() => break,
                res = post(command) => res,
            };
            if let Err(error) = sent {
                eprintln!("Sidecar user speech delivery failed: {error}");
                if !is_failure_report {
                    let _ = tokio::select! {
                        biased;
                        _ = stop.cancelled() => break,
                        res = post(Command::UserSpeechFailed {
                            turn_id,
                            reason: format!("Sidecar user speech delivery failed: {error}"),
                        }) => res,
                    };
                }
            }
        }
    };
    let transmit_shared = cascade_shared.clone();
    let transmit = async {
        let mut control_open = cascade_control_rx.is_some();
        loop {
            let mut extra_cancel_speech = false;
            let command = tokio::select! {
                biased;
                Ok(()) = takeover.changed() => {
                    if let Some(shared) = &transmit_shared {
                        shared.on_cancel_speech_sent();
                        extra_cancel_speech = true;
                    }
                    Command::Interrupt
                }
                ctrl = async {
                    match cascade_control_rx.as_mut() {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                }, if control_open && !stop.is_cancelled() => match ctrl {
                    Some(cascade::CascadeControl::UserUtterance { text, start_ms }) => {
                        Command::UserUtterance { text, start_ms }
                    }
                    Some(cascade::CascadeControl::CancelSpeech) => Command::CancelSpeech,
                    Some(cascade::CascadeControl::SyntheticPlayout(report)) => {
                        Command::Playout { report }
                    }
                    None => {
                        control_open = false;
                        continue;
                    }
                },
                msg = incoming.recv() => match msg {
                    Some(Input::Media(m)) if !stop.is_cancelled() => Command::Media {
                        audio: STANDARD.encode(m.audio),
                        jpeg: m.jpeg.map(|j| STANDARD.encode(j)),
                        force_listen: m.force_listen,
                    },
                    Some(Input::Media(_)) => continue,
                    Some(Input::Playout(mut report)) => {
                        if let Some(shared) = &transmit_shared {
                            shared.annotate_playout(&mut report);
                        }
                        Command::Playout { report }
                    }
                    Some(Input::Context(Context::UserEndpoint { through_ms })) => Command::UserEndpoint { through_ms },
                    None => break,
                    _ => return Err("Unexpected device command".into()),
                },
                unplayed = async {
                    match transmit_shared.as_ref() {
                        Some(shared) => shared.next_unplayed_receipt(&stop).await,
                        None => std::future::pending().await,
                    }
                }, if transmit_shared.is_some() && !stop.is_cancelled() => match unplayed {
                    Some(report) => Command::Playout { report },
                    None => continue,
                }
            };
            post(command).await?;
            if extra_cancel_speech && !stop.is_cancelled() {
                post(Command::CancelSpeech).await?;
            }
        }
        if !config.test {
            post(Command::Hangup).await?;
        }
        Ok::<_, String>(())
    };
    let network = async {
        let result = drain_on_stop(
            &stop,
            async {
                tokio::try_join!(transmit, receive)?;
                Ok(())
            },
            async {
                if !config.test {
                    post(Command::StopActions).await?;
                }
                Ok(())
            },
        )
        .await;
        stop.cancel();
        if result.is_err() {
            return close_after(&sub, result).await;
        }
        result
    };
    let (device, network, (), (), vad_res, tts_res) = tokio::join!(
        device,
        network,
        display,
        sidecar,
        cascade_vad_asr,
        cascade_tts
    );
    let mut final_res = match (device, network) {
        (Err(error), Err(other)) => Err(format!("{error}. {other}")),
        (result, Ok(())) | (Ok(()), result) => result,
    };
    for extra in [vad_res, tts_res] {
        if let Err(err) = extra {
            final_res = match final_res {
                Ok(()) => Err(err),
                Err(existing) => Err(format!("{existing}. {err}")),
            };
        }
    }
    final_res
}

async fn drain_on_stop(
    stop: &CancellationToken,
    network: impl Future<Output = Result<(), String>>,
    stop_actions: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    tokio::pin!(network);
    tokio::select! {
        result = &mut network => result,
        _ = stop.cancelled() => tokio::time::timeout(CLOSE_LIMIT, async {
            tokio::try_join!(biased; stop_actions, network)?;
            Ok(())
        }).await
            .map_err(|_| "Realtime hangup timed out")?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(controller: &Controller) -> CallTask {
        controller
            .begin(CancellationToken::new(), watch::channel(false).0)
            .unwrap()
    }

    #[tokio::test]
    async fn terminal_observation_is_optional_and_a_panic_releases_the_device_slot() {
        let controller = Controller::default();
        let mut first = start(&controller);
        first.result = Some(Ok(()));
        drop(first);
        let second = start(&controller);
        let task = tokio::spawn(async move {
            let _call = second;
            panic!("device task panic");
        });
        assert!(task.await.unwrap_err().is_panic());
        assert_eq!(controller.next().await.unwrap()["phase"], "error");
        let mut third = start(&controller);
        third.state.send_modify(|s| s.latency_ms = Some(25));
        third.result = Some(Err("disconnected".into()));
        drop(third);
        let failed = controller.next().await.unwrap();
        assert_eq!(failed["error"], "disconnected");
        assert!(failed["latencyMs"].is_null());
        let _next = start(&controller);
    }

    #[tokio::test]
    async fn stop_waits_for_the_native_owner_even_without_a_reader() {
        let controller = Controller::default();
        let token = CancellationToken::new();
        let mut call = controller
            .begin(token.clone(), watch::channel(false).0)
            .unwrap();
        let release = async {
            token.cancelled().await;
            assert!(
                controller
                    .begin(CancellationToken::new(), watch::channel(false).0)
                    .is_err()
            );
            call.result = Some(Ok(()));
            drop(call);
        };
        tokio::join!(controller.stop(), release);
        assert_eq!(controller.next().await.unwrap()["phase"], "idle");
        let _next = start(&controller);
    }

    #[tokio::test]
    async fn hangup_stops_actions_before_device_cleanup_releases_playout() {
        let controller = Controller::default();
        let stop = CancellationToken::new();
        let mut task = controller
            .begin(stop.clone(), watch::channel(false).0)
            .unwrap();
        let (input, mut tail) = mpsc::channel(1);
        let (sent, cancelled) = tokio::sync::oneshot::channel();
        let network = drain_on_stop(
            &stop,
            async {
                assert_eq!(tail.recv().await, Some("final playout"));
                Ok(())
            },
            async {
                sent.send(()).unwrap();
                Ok(())
            },
        );
        let cleanup = async {
            cancelled.await.unwrap();
            input.send("final playout").await.unwrap();
            task.result = Some(Ok(()));
            drop(task);
        };
        let ((), result, ()) = tokio::join!(controller.stop(), network, cleanup);
        result.unwrap();
    }

    #[tokio::test]
    async fn hangup_drains_pending_reports_but_a_stuck_peer_cannot_hold_the_slot() {
        let stop = CancellationToken::new();
        stop.cancel();
        let delivered = async {
            tokio::task::yield_now().await;
            Ok(())
        };
        drain_on_stop(&stop, delivered, async { Ok(()) })
            .await
            .unwrap();
        let stuck = drain_on_stop(&stop, std::future::pending(), async { Ok(()) });
        assert!(
            tokio::time::timeout(Duration::from_secs(6), stuck)
                .await
                .unwrap()
                .is_err()
        );
    }
}
