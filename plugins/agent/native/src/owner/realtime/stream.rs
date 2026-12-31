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
use super::{DelegateToMainModel, Owner, action, cascade, connection, driver, sidecar_asr};
use base64::{Engine, engine::general_purpose::STANDARD};
use maka_agent_api::contract::{
    RealtimeCallMode, RealtimeCommand, RealtimeConnection, RealtimeConnections, RealtimePush,
    RealtimeStart, RealtimeUpdate,
};
use maka_host_runtime::application::{Context, HostCallerAuthority};
use maka_model::duplex::{
    ActivityHint, CallSpeaker, ContextSupport, ContinuityFuture, ContinuitySource, Event, Input,
    Media, RollBudget, Setup, TranscriptEvent,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

pub(in crate::owner) struct Link {
    id: Uuid,
    input: mpsc::Sender<Input>,
    interrupt: watch::Sender<u64>,
    actions: tokio_util::sync::CancellationToken,
    sidecar: Option<(mpsc::Sender<sidecar_asr::SidecarInput>, Arc<AtomicU64>)>,
}

struct ContinuityBridge {
    tx: mpsc::Sender<driver::ContinuityRequest>,
}

impl ContinuitySource for ContinuityBridge {
    fn prewarm(&self, effective_limit_tokens: Option<u32>) {
        let _ = self.tx.try_send(driver::ContinuityRequest::Prewarm {
            effective_limit_tokens,
        });
    }

    fn rebuild_bootstrap(&self, budget: RollBudget) -> ContinuityFuture {
        let tx = self.tx.clone();
        Box::pin(async move {
            let (reply, rx) = oneshot::channel();
            tx.send(driver::ContinuityRequest::Rebuild { budget, reply })
                .await
                .map_err(|_| "realtime_driver_closed".to_owned())?;
            rx.await.map_err(|_| "realtime_driver_closed".to_owned())?
        })
    }
}

fn desktop(context: &Context) -> Result<(), String> {
    if !matches!(
        context.caller().and_then(|c| c.host_authority()),
        Some(HostCallerAuthority::Local)
    ) {
        return Err("realtime_local_desktop_required".into());
    }
    Ok(())
}

pub(crate) async fn connections(
    owner: &Owner,
    input: RealtimeConnections,
    context: &Context,
) -> Result<Vec<RealtimeConnection>, String> {
    desktop(context)?;
    Ok(connection::candidates(owner, input.backend)
        .await?
        .into_iter()
        .map(|row| RealtimeConnection {
            connection_id: row.basis.connection_id,
            name: row.name,
            base_url: row.base_url,
        })
        .collect())
}

pub(crate) async fn push(
    owner: &Owner,
    packet: RealtimePush,
    context: &Context,
) -> Result<(), String> {
    desktop(context)?;
    send(owner, packet).await
}

async fn send(owner: &Owner, packet: RealtimePush) -> Result<(), String> {
    let tx = {
        let active = owner.baka.realtime.lock().unwrap();
        let link = active
            .as_ref()
            .filter(|l| l.id == packet.id)
            .ok_or("realtime_call_inactive")?;
        match packet.command {
            RealtimeCommand::Interrupt => {
                link.interrupt.send_modify(|v| *v += 1);
                return Ok(());
            }
            RealtimeCommand::StopActions => {
                link.actions.cancel();
                return Ok(());
            }
            RealtimeCommand::UserSpeechStarted { turn_id } => {
                if let Some((sidecar, dropped)) = &link.sidecar
                    && let Err(error) = sidecar.try_send(sidecar_asr::SidecarInput::Started {
                        turn_id,
                        occurred_at: super::timestamp(),
                    })
                {
                    dropped.fetch_max(turn_id, Ordering::Release);
                    tracing::warn!(turn_id, %error, "Sidecar ASR queue could not accept speech start");
                }
                return Ok(());
            }
            RealtimeCommand::UserSpeechAudio { turn_id, audio } => {
                if let Some((sidecar, dropped)) = &link.sidecar
                    && let Err(error) =
                        sidecar.try_send(sidecar_asr::SidecarInput::Audio { turn_id, audio })
                {
                    dropped.fetch_max(turn_id, Ordering::Release);
                    tracing::warn!(turn_id, %error, "Sidecar ASR queue could not accept speech audio");
                }
                return Ok(());
            }
            RealtimeCommand::UserSpeechFailed { turn_id, reason } => {
                if let Some((sidecar, dropped)) = &link.sidecar
                    && let Err(error) =
                        sidecar.try_send(sidecar_asr::SidecarInput::Failed { turn_id, reason })
                {
                    dropped.fetch_max(turn_id, Ordering::Release);
                    tracing::warn!(turn_id, %error, "Sidecar ASR queue could not accept speech failure");
                }
                return Ok(());
            }
            RealtimeCommand::Hangup => {
                link.actions.cancel();
            }
            RealtimeCommand::Media { .. }
            | RealtimeCommand::Playout { .. }
            | RealtimeCommand::UserEndpoint { .. }
            | RealtimeCommand::UserUtterance { .. }
            | RealtimeCommand::CancelSpeech => {}
        }
        link.input.clone()
    };
    let decode = |s: String| STANDARD.decode(s).map_err(|e| e.to_string());
    let command = match packet.command {
        RealtimeCommand::Media {
            audio,
            jpeg,
            force_listen,
        } => Input::Media(Media {
            audio: decode(audio)?,
            jpeg: jpeg.map(decode).transpose()?,
            force_listen,
        }),
        RealtimeCommand::Playout { report } => Input::Playout(report),
        RealtimeCommand::UserEndpoint { through_ms } => {
            Input::Context(maka_model::duplex::Context::UserEndpoint { through_ms })
        }
        RealtimeCommand::UserUtterance { text, start_ms } => {
            Input::UserUtterance { text, start_ms }
        }
        RealtimeCommand::CancelSpeech => Input::CancelSpeech,
        RealtimeCommand::Hangup => Input::Close,
        RealtimeCommand::Interrupt
        | RealtimeCommand::StopActions
        | RealtimeCommand::UserSpeechStarted { .. }
        | RealtimeCommand::UserSpeechAudio { .. }
        | RealtimeCommand::UserSpeechFailed { .. } => unreachable!(),
    };
    tx.send(command)
        .await
        .map_err(|_| "realtime_input_closed".into())
}

struct Active<'a>(&'a Owner);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.baka.realtime.lock().unwrap().take();
    }
}

pub(crate) async fn call(
    owner: Arc<Owner>,
    config: RealtimeStart,
    context: Context,
) -> Result<RealtimeUpdate, String> {
    desktop(&context)?;
    let (model, realtime_backend) = match config.mode {
        RealtimeCallMode::Realtime => {
            let backend = config.backend.ok_or("Missing realtime protocol backend")?;
            let model = config
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| backend.default_model())
                .to_owned();
            (model, Some(backend))
        }
        RealtimeCallMode::Cascade => {
            let selection = cascade::resolve_selection(&config)?;
            (selection.model_id, None)
        }
    };
    let id = Uuid::new_v4();
    let (input, rx) = mpsc::channel(16);
    let (events, mut output) = mpsc::channel(32);
    let (interrupt, interrupted) = watch::channel(0);
    let stop = context.scope().cancellation.child_token();
    let actions = stop.child_token();
    {
        let mut active = owner.baka.realtime.lock().unwrap();
        if active.is_some() {
            return Err("realtime_call_already_active".into());
        }
        *active = Some(Link {
            id,
            input: input.clone(),
            interrupt: interrupt.clone(),
            actions: actions.clone(),
            sidecar: None,
        });
    }
    let _active = Active(&owner);
    let request = owner
        .services
        .request(context.scope().identity.clone(), actions)?;
    let result: Result<RealtimeUpdate, String> = async {
        let (call, setup, sidecar_config, sidecar_user_transcript, support, adapter) = match config
            .mode
        {
            RealtimeCallMode::Realtime => {
                let backend = realtime_backend.expect("validated realtime backend");
                let adapter = maka_model::duplex::adapter(backend, config.screen);
                let caps = adapter.capabilities();
                let configured_limit =
                    connection::resolve_configured_limit(&owner, &config, &model).await;
                let (call, setup, sidecar_config, sidecar_user_transcript) = if config.test {
                    (
                        None,
                        Setup {
                            interrupt,
                            model,
                            system: "Streaming Duplex Conversation!".into(),
                            bootstrap: Default::default(),
                            tools: vec![action::<DelegateToMainModel>(
                                "DelegateToMainModel",
                                "Queue work in this conversation.",
                            )],
                        },
                        None,
                        false,
                    )
                } else {
                    let transcript_cap = sidecar_asr::UserTranscriptCapability::resolve(
                        caps.emits_user_transcript,
                        &request,
                    )
                    .await;
                    let allow_voice_choices = transcript_cap.allows_voice_choices();
                    let sidecar_user_transcript = transcript_cap.uses_sidecar();
                    let sidecar_config = transcript_cap.into_sidecar_target().map(|target| {
                        let (sidecar_tx, sidecar_rx) = mpsc::channel(32);
                        let dropped_turn = Arc::new(AtomicU64::new(0));
                        if let Some(link) = owner.baka.realtime.lock().unwrap().as_mut()
                            && link.id == id
                        {
                            link.sidecar = Some((sidecar_tx, dropped_turn.clone()));
                        }
                        sidecar_asr::SidecarConfig::new(target, sidecar_rx, dropped_turn)
                    });
                    let (call, setup) = driver::open(
                        &owner,
                        &request,
                        backend,
                        model,
                        config.screen,
                        allow_voice_choices,
                        configured_limit,
                        interrupt,
                    )
                    .await?;
                    (Some(call), setup, sidecar_config, sidecar_user_transcript)
                };
                (
                    call,
                    setup,
                    sidecar_config,
                    sidecar_user_transcript,
                    caps.context,
                    Some(adapter),
                )
            }
            RealtimeCallMode::Cascade => {
                let configured_limit = cascade::resolve_configured_limit(&owner, &config).await;
                let (call, setup) = if config.test {
                    (
                        None,
                        Setup {
                            interrupt,
                            model,
                            system: "Cascade Voice Conversation".into(),
                            bootstrap: Default::default(),
                            tools: vec![action::<DelegateToMainModel>(
                                "DelegateToMainModel",
                                "Queue work in this conversation.",
                            )],
                        },
                    )
                } else {
                    let (call, setup) =
                        driver::open_cascade(&owner, &request, model, configured_limit, interrupt)
                            .await?;
                    (Some(call), setup)
                };
                (
                    call,
                    setup,
                    None,
                    false,
                    ContextSupport::StandaloneEvent,
                    None,
                )
            }
        };
        let (actions, queue) = mpsc::channel(32);
        let (continuity_tx, continuity_rx) = mpsc::channel(8);
        let continuity: Option<Arc<dyn ContinuitySource>> = call
            .as_ref()
            .map(|_| Arc::new(ContinuityBridge { tx: continuity_tx }) as Arc<dyn ContinuitySource>);
        let cascade_language = call.as_ref().map(|c| c.spec.language).unwrap_or_default();
        let drive = async {
            if let Some(call) = call {
                driver::drive(
                    call,
                    &request,
                    queue,
                    continuity_rx,
                    input.clone(),
                    interrupted,
                    super::timestamp(),
                    support,
                    sidecar_config,
                )
                .await?;
            }
            Ok::<_, String>(())
        };
        let transport = async {
            match config.mode {
                RealtimeCallMode::Realtime => {
                    connection::run(
                        &owner,
                        &config,
                        adapter.expect("realtime adapter"),
                        setup,
                        rx,
                        events,
                        continuity,
                        stop.clone(),
                    )
                    .await
                }
                RealtimeCallMode::Cascade => {
                    cascade::run(
                        &owner,
                        &config,
                        setup,
                        cascade_language,
                        rx,
                        events,
                        stop.clone(),
                    )
                    .await
                }
            }
        };
        let forward = async {
            let actions = actions;
            while let Some(event) = output.recv().await {
                let update = match event {
                    Event::ActivityHint(ActivityHint::Ready) => {
                        if config.test {
                            input
                                .send(Input::Close)
                                .await
                                .map_err(|_| "realtime_probe_closed")?;
                        }
                        RealtimeUpdate::Ready {
                            id,
                            sidecar_user_transcript,
                        }
                    }
                    Event::ActivityHint(ActivityHint::Rejected(reason)) => return Err(reason),
                    Event::ActivityHint(ActivityHint::EpochDrained { .. }) => {
                        if !config.test {
                            actions
                                .send(event)
                                .await
                                .map_err(|_| "realtime_driver_closed")?;
                        }
                        continue;
                    }
                    Event::Closed(reason) => {
                        request.scope().cancellation.cancel();
                        tracing::debug!(%reason, "Realtime socket closed");
                        continue;
                    }
                    _ if config.test => continue,
                    Event::Action(_) => {
                        actions
                            .send(event)
                            .await
                            .map_err(|_| "realtime_driver_closed")?;
                        continue;
                    }
                    Event::Transcript(TranscriptEvent::Updated { text, speaker, .. }) => {
                        RealtimeUpdate::Caption {
                            text,
                            thinking: speaker == CallSpeaker::Baka,
                        }
                    }
                    Event::Transcript(TranscriptEvent::Finalized { .. }) => {
                        actions
                            .send(event)
                            .await
                            .map_err(|_| "realtime_driver_closed")?;
                        RealtimeUpdate::Caption {
                            text: String::new(),
                            thinking: false,
                        }
                    }
                    Event::BakaAudio { bytes, output } => RealtimeUpdate::Audio {
                        data: STANDARD.encode(bytes),
                        output,
                    },
                    Event::SpeakClause { id, output, text } => {
                        RealtimeUpdate::SpeakClause { id, output, text }
                    }
                    Event::StopAudio => RealtimeUpdate::StopAudio,
                    Event::ActivityHint(ActivityHint::FcDecision { unit, listen }) => {
                        RealtimeUpdate::FcDecision { unit, listen }
                    }
                    Event::ActivityHint(ActivityHint::AwaitPlayout { id, output }) => {
                        RealtimeUpdate::AwaitPlayout { id, output }
                    }
                    Event::ActivityHint(_) => continue,
                };
                context
                    .emit(serde_json::to_value(update).map_err(|e| e.to_string())?)
                    .await?;
            }
            Ok::<_, String>(())
        };
        tokio::try_join!(transport, forward, drive)?;
        Ok(RealtimeUpdate::Closed)
    }
    .await;
    stop.cancel();
    let finished = request.finish().await;
    let update = result?;
    finished?;
    Ok(update)
}

#[tokio::test]
async fn realtime_stop_actions_cancels_host_desktop_while_media_is_still_open() {
    use crate::owner::baka::realtime_desktop::fixture;
    use serde_json::json;
    let (fx, _, mut calls) = fixture().await;
    let request = fx.request();
    let id = Uuid::new_v4();
    let (input, mut media) = mpsc::channel(1);
    let interrupt = watch::Sender::default();
    let (mut call, _) = driver::open(
        &fx.owner,
        &request,
        maka_model::duplex::RealtimeProtocol::Minicpm,
        "live".into(),
        true,
        false,
        None,
        interrupt.clone(),
    )
    .await
    .unwrap();
    *fx.owner.baka.realtime.lock().unwrap() = Some(Link {
        id,
        input,
        interrupt,
        actions: request.scope().cancellation.clone(),
        sidecar: None,
    });
    let press = call.tool(
        "key",
        "Desktop".into(),
        json!({"steps":[{"op":"press","keys":"a"}]}),
    );
    let hangup = async {
        let (_, stop, _) = calls.recv().await.unwrap();
        assert!(!stop.is_cancelled());
        send(
            &fx.owner,
            RealtimePush {
                id,
                command: RealtimeCommand::StopActions,
            },
        )
        .await
        .unwrap();
        stop.cancelled().await;
        assert!(matches!(
            media.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        send(
            &fx.owner,
            RealtimePush {
                id,
                command: RealtimeCommand::Hangup,
            },
        )
        .await
        .unwrap();
        assert!(matches!(media.recv().await, Some(Input::Close)));
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(press, hangup)
    })
    .await
    .unwrap();
    assert_ne!(
        result.unwrap().0,
        maka_agent_facts::tool_call::ToolSettlement::Returned
    );
    fx.owner.baka.realtime.lock().unwrap().take();
    call.close().await.unwrap();
    request.finish().await.unwrap();
    fx.shutdown().await;
}
