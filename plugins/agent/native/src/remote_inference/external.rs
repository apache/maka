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

use super::{
    EXTERNAL_CHANNEL, FrameReader, admit_peer_execution,
    protocol::{ExternalClientFrame, ExternalServerFrame, RemoteAttachmentManifest},
    write_chunked_file, write_frame, write_frame_cancellable,
};
use crate::{
    executor::{
        RecoveryDescriptor, TaskBinding,
        external::{
            HistoryDelivery, HostBoundTools, HostTools, Inputs, MaterializedFile, Materials,
            RemoteToolProxy, append_file_summary, prepare_attachments, remove_materialized_dir,
        },
    },
    owner::Owner,
};
use futures_util::future::BoxFuture;
use maka_agent_facts::attachment::{native_image_extension, sanitize_attachment_filename};
use maka_agent_ports::executor::{
    Admitted, Error, Execution, Outcome, OutputSink, Request, RootSettlementOwner, Settlement,
};
use maka_host_runtime::application::{RootRouter, RootStream, RootStreamPeer, ShareTarget};
use maka_plugin_core::operation::OperationCleanup;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};
use tokio::{
    io::AsyncWriteExt,
    sync::{Notify, mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct OutboundFrame {
    frame: ExternalClientFrame,
    attachment_paths: Vec<PathBuf>,
    // Field order matters: drop Materials first (clears read-only bits on Windows)
    // before TempDir removes the outer directory, once writer_task finishes streaming.
    _materials: Option<Materials>,
    _temp_dir: Option<tempfile::TempDir>,
}

impl OutboundFrame {
    fn control(frame: ExternalClientFrame) -> Self {
        Self {
            frame,
            attachment_paths: Vec::new(),
            _materials: None,
            _temp_dir: None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct RemoteExternalBackend {
    pub host_root_id: String,
    pub router: Arc<dyn RootRouter>,
    pub package_id: String,
    pub activation: String,
    pub memory_refresh: Option<crate::executor::external::ExternalMemoryRefresh>,
    pub active_acp_protocols:
        Arc<std::sync::RwLock<BTreeMap<maka_agent_facts::durable::RunId, u8>>>,
}

impl RemoteExternalBackend {
    pub(crate) fn set_active_acp_protocol(
        &self,
        run_id: maka_agent_facts::durable::RunId,
        version: u8,
    ) {
        self.active_acp_protocols
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(run_id, version);
    }

    pub(crate) fn clear_active_acp_protocol(&self, run_id: maka_agent_facts::durable::RunId) {
        self.active_acp_protocols
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&run_id);
    }

    pub(crate) fn active_acp_protocol(
        &self,
        run_id: maka_agent_facts::durable::RunId,
    ) -> Option<u8> {
        self.active_acp_protocols
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&run_id)
            .copied()
    }
    pub(crate) fn source_identity(&self) -> maka_agent_facts::executor::Binding {
        maka_agent_facts::executor::Binding {
            executor_id: "external".to_owned().try_into().expect("executor id"),
            package_id: self.package_id.clone(),
            entry_id: "remote-external".into(),
            activation: self.activation.clone(),
        }
    }

    pub(crate) fn admit(
        self: &Arc<Self>,
        request: Request,
        host_tools: Option<HostTools>,
        binding: Arc<dyn TaskBinding>,
        inputs: Arc<dyn Inputs>,
    ) -> Result<Admitted, Error> {
        let runtime = request
            .settings
            .runtime
            .clone()
            .ok_or_else(|| Error::Invalid("agent_executor_runtime_required".into()))?;
        Ok(Admitted {
            identity: self.source_identity(),
            execution: Box::new(RemoteExternalCall {
                backend: self.clone(),
                runtime,
                request,
                host_tools,
                binding,
                inputs,
            }),
        })
    }
}

struct RemoteExternalCall {
    backend: Arc<RemoteExternalBackend>,
    runtime: String,
    request: Request,
    host_tools: Option<HostTools>,
    binding: Arc<dyn TaskBinding>,
    inputs: Arc<dyn Inputs>,
}

struct RemoteSettlement {
    pending_tools: AtomicUsize,
    finished: AtomicBool,
    changed: Notify,
}

impl RemoteSettlement {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            pending_tools: AtomicUsize::new(0),
            finished: AtomicBool::new(false),
            changed: Notify::new(),
        })
    }

    fn is_drained(&self) -> bool {
        self.finished.load(Ordering::Acquire) && self.pending_tools.load(Ordering::Acquire) == 0
    }

    async fn wait_drained(&self) {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pending_tools.load(Ordering::Acquire) == 0 {
                return;
            }
            notified.await;
        }
    }
}

impl RootSettlementOwner for RemoteSettlement {
    fn original_root_cleanup(&self) -> OperationCleanup {
        if self.is_drained() {
            OperationCleanup::Confirmed
        } else {
            OperationCleanup::Unconfirmed
        }
    }

    fn original_root_cleanup_signal(self: Arc<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            loop {
                let notified = self.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.is_drained() {
                    return;
                }
                notified.await;
            }
        })
    }
}

impl Execution for RemoteExternalCall {
    fn execute(
        self: Box<Self>,
        custody: Arc<dyn maka_plugin_core::work::WorkCustody>,
        output: Arc<dyn OutputSink>,
        cancellation: CancellationToken,
    ) -> BoxFuture<'static, Settlement> {
        Box::pin(async move {
            let settlement = RemoteSettlement::new();
            let result = self
                .run(custody, output, cancellation, settlement.clone())
                .await;
            settlement.wait_drained().await;
            settlement.finished.store(true, Ordering::Release);
            settlement.changed.notify_waiters();
            Settlement::new(result, OperationCleanup::Confirmed, settlement)
        })
    }
}

impl RemoteExternalCall {
    async fn run(
        self,
        custody: Arc<dyn maka_plugin_core::work::WorkCustody>,
        output: Arc<dyn OutputSink>,
        cancellation: CancellationToken,
        settlement: Arc<RemoteSettlement>,
    ) -> Result<Outcome, Error> {
        if cancellation.is_cancelled() || self.binding.observation_retired().is_cancelled() {
            self.binding.cleanup(OperationCleanup::Confirmed).await?;
            return Err(Error::ObservationRetired);
        }
        let tools = Arc::new(
            HostBoundTools::bind_with_source(
                self.host_tools.clone(),
                &self.request,
                custody,
                self.backend.source_identity(),
                cancellation.clone(),
            )
            .await?,
        );
        // Remote external agents run on a peer Host that cannot read a Work Host tempdir,
        // and Work Host turns currently pass `last_delivered = None` on every turn; keep
        // remote delivery on the bounded inline tail (`InlineOnly`, 64 KiB) until remote
        // cross-turn delivery tracking exists.
        let temp_dir = tempfile::tempdir().map_err(|e| Error::Provider(e.to_string()))?;
        let (artifacts, scope) = self.inputs.artifacts();
        let mut materials = prepare_attachments(
            &artifacts,
            &scope,
            &self.request.content,
            self.request.language,
            &cancellation,
            temp_dir.path(),
        )
        .await?;
        let mut attachments_meta = Vec::new();
        let mut attachment_paths: Vec<PathBuf> = Vec::new();
        for img in &materials.images {
            let name = Path::new(&img.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_owned();
            attachments_meta.push(RemoteAttachmentManifest {
                name,
                mime_type: img.media_type.clone(),
                is_image: true,
            });
            attachment_paths.push(PathBuf::from(&img.path));
        }
        for file in &materials.files {
            attachments_meta.push(RemoteAttachmentManifest {
                name: file.name.clone(),
                mime_type: file.mime_type.clone(),
                is_image: false,
            });
            attachment_paths.push(PathBuf::from(&file.path));
        }
        let history_delivery = HistoryDelivery::for_remote();
        let _ = history_delivery
            .apply(
                self.inputs.as_ref(),
                self.request.task_id,
                None,
                temp_dir.path(),
                &mut materials.message,
            )
            .await?;

        let stream = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                self.binding.cleanup(OperationCleanup::Confirmed).await?;
                return Err(Error::Cancelled);
            }
            opened = self.backend.router.open_stream(&self.backend.host_root_id, EXTERNAL_CHANNEL) => {
                opened.map_err(|e| Error::Provider(format!("remote host unavailable: {e}")))?
            }
        };
        self.binding
            .bound(RecoveryDescriptor::Remote {
                host_root_id: self.backend.host_root_id.clone(),
                runtime: self.runtime.clone(),
            })
            .await?;

        let (reader, writer) = tokio::io::split(stream);
        let mut reader = FrameReader::new(reader);
        let (tx, mut rx) = mpsc::channel::<OutboundFrame>(64);
        let (writer_err_tx, mut writer_err_rx) = oneshot::channel::<String>();
        let writer_task = tokio::spawn(async move {
            let mut writer = writer;
            let mut writer_err_tx = Some(writer_err_tx);
            while let Some(outbound) = rx.recv().await {
                if let Err(err) = write_frame(&mut writer, &outbound.frame).await {
                    let _ = writer.shutdown().await;
                    if let Some(tx) = writer_err_tx.take() {
                        let _ = tx.send(format!("remote external write failed: {err}"));
                    }
                    return;
                }
                for path in &outbound.attachment_paths {
                    if let Err(err) = write_chunked_file(&mut writer, path).await {
                        let _ = writer.shutdown().await;
                        if let Some(tx) = writer_err_tx.take() {
                            let _ = tx.send(format!("remote attachment transfer failed: {err}"));
                        }
                        return;
                    }
                }
            }
            let _ = writer.shutdown().await;
        });

        let start = OutboundFrame {
            frame: ExternalClientFrame::Start {
                session_id: self.request.conversation_key.clone(),
                runtime: self.runtime.clone(),
                model: self.request.settings.model.clone(),
                effort: self
                    .request
                    .settings
                    .thinking_level
                    .as_ref()
                    .map(|e| e.as_str().to_owned()),
                message: std::mem::take(&mut materials.message),
                instructions: self.request.instructions.clone(),
                workspace_path: self.request.cwd.clone(),
                tool_definitions: tools.definitions(),
                attachments: attachments_meta,
                history_delivery: Some(history_delivery),
                supports_turn_usage_timing: true,
                supports_acp_protocol: true,
            },
            attachment_paths,
            _materials: Some(materials),
            _temp_dir: Some(temp_dir),
        };
        if tx.send(start).await.is_err() {
            drop(tx);
            let _ = writer_task.await;
            self.binding.cleanup(OperationCleanup::Confirmed).await?;
            return Err(Error::Provider(
                "remote external stream closed before start".into(),
            ));
        }

        let finish_signal = tools.finish_signal();
        let active_calls: Arc<Mutex<BTreeMap<Uuid, CancellationToken>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        struct RemoteAcpProtocolGuard {
            backend: Arc<RemoteExternalBackend>,
            run_id: maka_agent_facts::durable::RunId,
        }
        impl Drop for RemoteAcpProtocolGuard {
            fn drop(&mut self) {
                self.backend.clear_active_acp_protocol(self.run_id);
            }
        }
        let _acp_protocol_guard = RemoteAcpProtocolGuard {
            backend: self.backend.clone(),
            run_id: self.request.execution.run_id,
        };
        let mut cancel_sent = false;
        let mut finish_sent = false;
        let mut steering_failed = false;
        let mut steering_closed = !matches!(
            crate::executor::remote_external_active_delivery(
                self.request.settings.runtime.as_deref(),
                None,
            ),
            crate::executor::ActiveDelivery::Steer
        );
        let mut peak_context_used = 0u64;
        let mut final_context_used = 0u64;

        let outcome: Result<Outcome, Error> = loop {
            tokio::select! {
                biased;
                () = cancellation.cancelled(), if !cancel_sent => {
                    cancel_sent = true;
                    let _ = tx.send(OutboundFrame::control(ExternalClientFrame::Cancel)).await;
                    for tok in active_calls.lock().unwrap().values() {
                        tok.cancel();
                    }
                }
                () = finish_signal.cancelled(), if !finish_sent => {
                    finish_sent = true;
                    let _ = tx.send(OutboundFrame::control(ExternalClientFrame::FinishTurn)).await;
                }
                Ok(err_msg) = &mut writer_err_rx => {
                    break Ok(Outcome::Failed {
                        message: err_msg,
                        code: Some("remote_external_write_error".into()),
                        recoverable: false,
                    });
                }
                ready = self.inputs.steering_ready(self.request.task_id), if !cancel_sent && !steering_closed => {
                    match ready {
                        Err(error) => {
                            tracing::warn!(%error, "Remote steering watcher failed; disabling steering for this turn");
                            steering_failed = true;
                            steering_closed = true;
                        }
                        Ok(()) => {
                            let pending = match self.inputs.take_steering(self.request.task_id).await {
                                Ok(pending) => pending,
                                Err(error) => {
                                    tracing::warn!(%error, "Failed to take pending steering input");
                                    steering_failed = true;
                                    steering_closed = true;
                                    continue;
                                }
                            };
                            for content in pending.into_iter() {
                                let steer_dir = match tempfile::tempdir() {
                                    Ok(dir) => dir,
                                    Err(error) => {
                                        tracing::warn!(%error, "Failed to create steering temp dir");
                                        break;
                                    }
                                };
                                let mut steer_materials = match prepare_attachments(
                                    &artifacts,
                                    &scope,
                                    &content,
                                    self.request.language,
                                    &cancellation,
                                    steer_dir.path(),
                                )
                                .await
                                {
                                    Ok(materials) => materials,
                                    Err(error) => {
                                        tracing::warn!(%error, "Failed to materialize remote steering attachments");
                                        continue;
                                    }
                                };
                                let mut meta = Vec::new();
                                let mut paths = Vec::new();
                                for img in &steer_materials.images {
                                    let name = Path::new(&img.path)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("image")
                                        .to_owned();
                                    meta.push(RemoteAttachmentManifest {
                                        name,
                                        mime_type: img.media_type.clone(),
                                        is_image: true,
                                    });
                                    paths.push(PathBuf::from(&img.path));
                                }
                                for file in &steer_materials.files {
                                    meta.push(RemoteAttachmentManifest {
                                        name: file.name.clone(),
                                        mime_type: file.mime_type.clone(),
                                        is_image: false,
                                    });
                                    paths.push(PathBuf::from(&file.path));
                                }
                                let steer_message = std::mem::take(&mut steer_materials.message);
                                if tx
                                    .send(OutboundFrame {
                                        frame: ExternalClientFrame::Steer {
                                            message: steer_message,
                                            attachments: meta,
                                        },
                                        attachment_paths: paths,
                                        _materials: Some(steer_materials),
                                        _temp_dir: Some(steer_dir),
                                    })
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        }
                    }
                }
                frame = reader.read_frame::<ExternalServerFrame>() => {
                    match frame {
                        Ok(Some(ExternalServerFrame::Output(item))) => {
                            if let maka_agent_facts::executor::Output::ContextUsage(ref usage) =
                                item
                            {
                                peak_context_used = peak_context_used.max(usage.used);
                                final_context_used = usage.used;
                            }
                            if let Err(error) = output.emit(item).await {
                                break Err(error);
                            }
                        }
                        Ok(Some(ExternalServerFrame::TurnUsage {
                            usage,
                            model_time_ms,
                        })) => {
                            if let Err(error) = output.turn_usage(usage, model_time_ms).await {
                                break Err(error);
                            }
                        }
                        Ok(Some(ExternalServerFrame::ToolCall { call_id, name, arguments })) => {
                            let call_cancel = cancellation.child_token();
                            active_calls.lock().unwrap().insert(call_id, call_cancel.clone());
                            settlement.pending_tools.fetch_add(1, Ordering::AcqRel);
                            let tools = tools.clone();
                            let tx = tx.clone();
                            let active_calls = active_calls.clone();
                            let settlement = settlement.clone();
                            let finish_signal = finish_signal.clone();
                            tokio::spawn(async move {
                                let (value, fatal) = tools.invoke(name, arguments, call_cancel).await;
                                active_calls.lock().unwrap().remove(&call_id);
                                if finish_signal.is_cancelled() {
                                    let _ = tx
                                        .send(OutboundFrame::control(ExternalClientFrame::FinishTurn))
                                        .await;
                                }
                                let _ = tx
                                    .send(OutboundFrame::control(ExternalClientFrame::ToolResult {
                                        call_id,
                                        value,
                                        fatal_error: fatal.map(|e| e.to_string()),
                                    }))
                                    .await;
                                settlement.pending_tools.fetch_sub(1, Ordering::AcqRel);
                                settlement.changed.notify_waiters();
                            });
                        }
                        Ok(Some(ExternalServerFrame::ToolCancel { call_id })) => {
                            if let Some(tok) = active_calls.lock().unwrap().get(&call_id) {
                                tok.cancel();
                            }
                        }
                        Ok(Some(ExternalServerFrame::AcpProtocol { version })) => {
                            self.backend
                                .set_active_acp_protocol(self.request.execution.run_id, version);
                            if !steering_failed {
                                steering_closed = !matches!(
                                    crate::executor::remote_external_active_delivery(
                                        self.request.settings.runtime.as_deref(),
                                        Some(version),
                                    ),
                                    crate::executor::ActiveDelivery::Steer
                                );
                            }
                        }
                        Ok(Some(ExternalServerFrame::Completed(outcome))) => break Ok(outcome),
                        Ok(Some(ExternalServerFrame::Failed { message, cancelled })) => {
                            if cancelled {
                                break Ok(Outcome::Cancelled { reason: Some(message) });
                            }
                            break Ok(Outcome::Failed {
                                message,
                                code: Some("remote_external_failed".into()),
                                recoverable: false,
                            });
                        }
                        Ok(None) => {
                            if cancel_sent {
                                break Ok(Outcome::Cancelled {
                                    reason: Some("Remote external agent cancelled".into()),
                                });
                            }
                            break Ok(Outcome::Failed {
                                message: "Remote external agent disconnected".into(),
                                code: Some("remote_external_disconnected".into()),
                                recoverable: false,
                            });
                        }
                        Err(error) => {
                            break Ok(Outcome::Failed {
                                message: format!("Remote external agent stream error: {error}"),
                                code: Some("remote_external_stream_error".into()),
                                recoverable: false,
                            });
                        }
                    }
                }
            }
        };

        if outcome.is_err() && !cancel_sent {
            let _ = tx
                .send(OutboundFrame::control(ExternalClientFrame::Cancel))
                .await;
        }
        // Cancel any still in-flight reverse MCP tool calls before waiting for settlement drain
        // so disconnect/failure never hangs on a pending tool approval or long-running shell.
        for tok in active_calls.lock().unwrap().values() {
            tok.cancel();
        }
        drop(tx);
        let _ = writer_task.await;
        if final_context_used > 0
            && self.request.conversation_key == self.request.execution.session_id
            && let Some(memory_refresh) = &self.backend.memory_refresh
        {
            memory_refresh
                .observe_remote_context_usage(
                    &self.request.execution.session_id,
                    peak_context_used,
                    final_context_used,
                )
                .await;
        }
        settlement.wait_drained().await;
        self.binding.cleanup(OperationCleanup::Confirmed).await?;
        if let Ok(ref outcome) = outcome {
            tracing::debug!(?outcome, "Remote external agent turn settled");
        }
        outcome
    }
}

struct RemoteOutputSink {
    tokens: AtomicU64,
    cumulative_usage: bool,
    supports_turn_usage_timing: bool,
    tx: mpsc::Sender<ExternalServerFrame>,
}

impl RemoteOutputSink {
    fn record_turn_usage(&self, usage: &maka_agent_facts::executor::TurnUsage) {
        let delta = usage
            .tokens
            .total_tokens()
            .max(usage.total_tokens.unwrap_or(0));
        self.tokens
            .update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                if self.cumulative_usage {
                    used.max(delta)
                } else {
                    used.saturating_add(delta)
                }
            });
    }
}

impl OutputSink for RemoteOutputSink {
    fn turn_usage(
        &self,
        usage: maka_agent_facts::executor::TurnUsage,
        model_time_ms: Option<u64>,
    ) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            self.record_turn_usage(&usage);
            let frame = if self.supports_turn_usage_timing {
                ExternalServerFrame::TurnUsage {
                    usage,
                    model_time_ms,
                }
            } else {
                ExternalServerFrame::Output(maka_agent_facts::executor::Output::TurnUsage { usage })
            };
            self.tx
                .send(frame)
                .await
                .map_err(|_| Error::ObservationRetired)
        })
    }

    fn emit(&self, output: maka_agent_facts::executor::Output) -> BoxFuture<'_, Result<(), Error>> {
        Box::pin(async move {
            if let maka_agent_facts::executor::Output::TurnUsage { usage } = &output {
                self.record_turn_usage(usage);
            }
            self.tx
                .send(ExternalServerFrame::Output(output))
                .await
                .map_err(|_| Error::ObservationRetired)
        })
    }
}

#[tokio::test]
async fn remote_turn_usage_adds_steered_turns_and_total_only_reports() {
    use maka_agent_facts::{executor::TurnUsage, model::ModelUsage};

    let (tx, mut rx) = mpsc::channel(1);
    let sink = RemoteOutputSink {
        tx,
        cumulative_usage: false,
        supports_turn_usage_timing: true,
        tokens: AtomicU64::new(0),
    };
    let tokens = ModelUsage {
        input_tokens: Some(70),
        output_tokens: Some(30),
        cache_read_tokens: Some(40),
        ..Default::default()
    };
    for (tokens, total_tokens, expected) in [
        (tokens, Some(100), 100),
        (ModelUsage::default(), Some(25), 125),
        (
            ModelUsage {
                output_tokens: Some(15),
                ..Default::default()
            },
            None,
            140,
        ),
        (ModelUsage::default(), Some(u64::MAX), u64::MAX),
    ] {
        let usage = TurnUsage {
            tokens,
            total_tokens,
            duration_ms: None,
        };
        sink.turn_usage(usage.clone(), Some(420)).await.unwrap();
        let Some(ExternalServerFrame::TurnUsage {
            usage: forwarded,
            model_time_ms,
        }) = rx.recv().await
        else {
            panic!("missing remote usage frame");
        };
        assert_eq!(forwarded, usage);
        assert_eq!(model_time_ms, Some(420));
        assert_eq!(sink.tokens.load(Ordering::Relaxed), expected);
    }
}

#[tokio::test]
async fn remote_turn_usage_preserves_model_time_and_avoids_double_counting_cumulative_updates() {
    use maka_agent_facts::{executor::TurnUsage, model::ModelUsage};

    let (tx, mut rx) = mpsc::channel(4);
    let sink = RemoteOutputSink {
        tx,
        cumulative_usage: true,
        supports_turn_usage_timing: true,
        tokens: AtomicU64::new(0),
    };
    for (output_tokens, total_tokens, model_time_ms, expected_budget) in [
        (70, 15_000, Some(350), 15_000),
        (120, 30_000, Some(680), 30_000),
        (120, 30_000, Some(700), 30_000),
    ] {
        let usage = TurnUsage {
            tokens: ModelUsage {
                input_tokens: Some(total_tokens - output_tokens),
                output_tokens: Some(output_tokens),
                ..Default::default()
            },
            total_tokens: Some(total_tokens),
            duration_ms: None,
        };
        sink.turn_usage(usage.clone(), model_time_ms).await.unwrap();
        let Some(ExternalServerFrame::TurnUsage {
            usage: forwarded,
            model_time_ms: forwarded_ms,
        }) = rx.recv().await
        else {
            panic!("missing remote TurnUsage frame");
        };
        assert_eq!(forwarded, usage);
        assert_eq!(forwarded_ms, model_time_ms);
        assert_eq!(sink.tokens.load(Ordering::Relaxed), expected_budget);
    }
}

#[tokio::test]
async fn remote_external_start_and_turn_usage_frame_remain_compatible_with_older_work_hosts() {
    use maka_agent_facts::{executor::TurnUsage, model::ModelUsage};

    let legacy_start = serde_json::json!({
        "kind": "start",
        "payload": {
            "session_id": "s1",
            "runtime": "antigravity",
            "model": null,
            "effort": null,
            "message": "hi",
            "instructions": null,
            "workspace_path": "/tmp",
            "tool_definitions": [],
            "attachments": []
        }
    });
    let parsed: ExternalClientFrame = serde_json::from_value(legacy_start).unwrap();
    let ExternalClientFrame::Start {
        history_delivery,
        supports_turn_usage_timing,
        supports_acp_protocol,
        ..
    } = parsed
    else {
        panic!("expected Start frame");
    };
    assert!(!supports_turn_usage_timing);
    assert!(!supports_acp_protocol);
    assert_eq!(history_delivery, None);

    #[derive(serde::Deserialize)]
    #[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
    enum LegacyClientFrame {
        Start {
            session_id: String,
            runtime: String,
            model: Option<String>,
            effort: Option<String>,
            message: String,
            instructions: Option<String>,
            workspace_path: String,
            tool_definitions: Vec<Value>,
            attachments: Vec<RemoteAttachmentManifest>,
        },
    }
    let modern_start = ExternalClientFrame::Start {
        session_id: "s1".into(),
        runtime: "antigravity".into(),
        model: None,
        effort: None,
        message: "hi".into(),
        instructions: None,
        workspace_path: "/tmp".into(),
        tool_definitions: Vec::new(),
        attachments: Vec::new(),
        history_delivery: Some(HistoryDelivery::InlineOrResource),
        supports_turn_usage_timing: true,
        supports_acp_protocol: true,
    };
    let wire = serde_json::to_vec(&modern_start).unwrap();
    assert!(matches!(
        serde_json::from_slice::<ExternalClientFrame>(&wire).unwrap(),
        ExternalClientFrame::Start {
            history_delivery: Some(HistoryDelivery::InlineOrResource),
            ..
        }
    ));
    let LegacyClientFrame::Start {
        session_id,
        runtime,
        model,
        effort,
        message,
        instructions,
        workspace_path,
        tool_definitions,
        attachments,
    } = serde_json::from_slice(&wire).unwrap();
    assert_eq!(session_id, "s1");
    assert_eq!(runtime, "antigravity");
    assert_eq!(model, None);
    assert_eq!(effort, None);
    assert_eq!(message, "hi");
    assert_eq!(instructions, None);
    assert_eq!(workspace_path, "/tmp");
    assert!(tool_definitions.is_empty());
    assert!(attachments.is_empty());

    let (tx, mut rx) = mpsc::channel(2);
    let legacy_sink = RemoteOutputSink {
        tx,
        cumulative_usage: false,
        supports_turn_usage_timing: false,
        tokens: AtomicU64::new(0),
    };
    let usage = TurnUsage {
        tokens: ModelUsage {
            input_tokens: Some(40),
            output_tokens: Some(10),
            ..Default::default()
        },
        total_tokens: Some(50),
        duration_ms: None,
    };
    legacy_sink
        .turn_usage(usage.clone(), Some(250))
        .await
        .unwrap();
    let Some(ExternalServerFrame::Output(maka_agent_facts::executor::Output::TurnUsage {
        usage: forwarded,
    })) = rx.recv().await
    else {
        panic!("older Work Host must receive legacy Output(TurnUsage) frame");
    };
    assert_eq!(forwarded, usage);
}

#[tokio::test]
async fn remote_external_skips_steering_for_interrupt_resume_runtimes_and_forwards_for_steerable_runtimes()
 {
    use crate::{executor::external::PreparedHistory, service::history::ReadableContextTail};
    use maka_agent_facts::{
        durable::{ExecutionIdentity, ExternalTaskId, RunId, RunOwner},
        executor::Settings as ExecutorSettings,
        input::MessageInput,
        language::Language,
    };
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use maka_host_runtime::application::{Attachments, RootCallError};

    struct DuplexRouter(Mutex<Option<tokio::io::DuplexStream>>);
    impl RootRouter for DuplexRouter {
        fn call<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: &'a str,
            _: Value,
            _: Attachments,
            _: Option<Uuid>,
        ) -> BoxFuture<'a, Result<Value, RootCallError>> {
            Box::pin(async { Err(RootCallError::Unavailable("unused".into())) })
        }

        fn open_stream<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
        ) -> BoxFuture<'a, Result<RootStream, RootCallError>> {
            let stream = self.0.lock().unwrap().take();
            Box::pin(async move {
                stream
                    .map(|s| Box::new(s) as RootStream)
                    .ok_or_else(|| RootCallError::Unavailable("stream already taken".into()))
            })
        }
    }

    struct TestCustody;
    impl maka_plugin_core::work::WorkCustody for TestCustody {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    struct TestBinding(CancellationToken);
    impl TaskBinding for TestBinding {
        fn observation_retired(&self) -> CancellationToken {
            self.0.clone()
        }
        fn owner_stop(&self) -> CancellationToken {
            CancellationToken::new()
        }
        fn admitted_steering_batches(&self) -> BoxFuture<'_, Result<u64, Error>> {
            Box::pin(async { Ok(0) })
        }
        fn stop_requested(&self) -> BoxFuture<'_, Result<bool, Error>> {
            Box::pin(async { Ok(false) })
        }
        fn execution_authority(
            &self,
        ) -> Result<Arc<dyn maka_agent_authority::executor::ExecutorAccess>, Error> {
            Err(Error::Unknown)
        }
        fn closed(&self, _: Outcome) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
        fn cleanup(&self, _: OperationCleanup) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
        fn bound(&self, _: RecoveryDescriptor) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct NoopSink;
    impl OutputSink for NoopSink {
        fn emit(&self, _: maka_agent_facts::executor::Output) -> BoxFuture<'_, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct PendingSteeringInputs {
        artifacts: maka_agent_state::artifacts::ArtifactStore,
        scope: maka_agent_state::artifacts::SessionScope,
        taken: AtomicUsize,
        pending: Mutex<Option<MessageInput>>,
    }

    impl Inputs for PendingSteeringInputs {
        fn artifacts(
            &self,
        ) -> (
            maka_agent_state::artifacts::ArtifactStore,
            maka_agent_state::artifacts::SessionScope,
        ) {
            (self.artifacts.clone(), self.scope.clone())
        }
        fn write_history<'a>(
            &'a self,
            _: ExternalTaskId,
            _: Option<RunId>,
            _: &'a mut (dyn tokio::io::AsyncWrite + Unpin + Send),
        ) -> BoxFuture<'a, Result<(), Error>> {
            Box::pin(async { Ok(()) })
        }
        fn read_history_tail<'a>(
            &'a self,
            _: ExternalTaskId,
            _: Option<RunId>,
            _: usize,
        ) -> BoxFuture<'a, Result<ReadableContextTail, Error>> {
            Box::pin(async {
                Ok(ReadableContextTail {
                    text: String::new(),
                    truncated: false,
                    complete: true,
                })
            })
        }
        fn prepare_inline_or_resource<'a>(
            &'a self,
            _: ExternalTaskId,
            _: Option<RunId>,
            _: usize,
        ) -> BoxFuture<'a, Result<PreparedHistory, Error>> {
            Box::pin(async { Ok(PreparedHistory::Inline(String::new())) })
        }
        fn steering_ready(&self, _: ExternalTaskId) -> BoxFuture<'_, Result<(), Error>> {
            let has_pending = self.pending.lock().unwrap().is_some();
            Box::pin(async move {
                if has_pending {
                    Ok(())
                } else {
                    std::future::pending().await
                }
            })
        }
        fn take_steering(
            &self,
            _: ExternalTaskId,
        ) -> BoxFuture<'_, Result<Option<MessageInput>, Error>> {
            self.taken.fetch_add(1, Ordering::SeqCst);
            let next = self.pending.lock().unwrap().take();
            Box::pin(async move { Ok(next) })
        }
    }

    for (label, runtime, server_acp_version, expect_steer) in [
        ("antigravity", "antigravity", None, false),
        ("custom_acp_v1", "custom-acp", Some(1), false),
        ("custom_acp_v2", "custom-acp", Some(2), true),
        ("custom_acp_legacy_peer", "custom-acp", None, false),
        ("codex", "codex", None, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .unwrap(),
        );
        let root_store = Arc::new(RootStore::open(root_owner, ROOT_MIGRATIONS).await.unwrap());
        let artifacts = maka_agent_state::artifacts::ArtifactStore::new(
            root_store.data_writer().expect("data writer"),
        );
        let scope = maka_agent_state::artifacts::SessionScope {
            owner: RunOwner {
                deployment: Uuid::new_v4(),
                namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
            },
            session: format!("sess-{label}"),
        };
        let inputs = Arc::new(PendingSteeringInputs {
            artifacts,
            scope,
            taken: AtomicUsize::new(0),
            pending: Mutex::new(Some(MessageInput::from("worker finished"))),
        });

        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let active_acp_protocols = Arc::new(std::sync::RwLock::new(BTreeMap::new()));
        let backend = Arc::new(RemoteExternalBackend {
            host_root_id: "peer-root".into(),
            router: Arc::new(DuplexRouter(Mutex::new(Some(client_io)))),
            package_id: "maka.agent.agent".into(),
            activation: "test-activation".into(),
            memory_refresh: None,
            active_acp_protocols: active_acp_protocols.clone(),
        });
        let run_id = RunId::new();
        let request = Request {
            task_id: ExternalTaskId::new(),
            language: Language::default(),
            execution: ExecutionIdentity {
                session_id: format!("sess-{label}"),
                turn_id: format!("turn-{label}"),
                run_id,
            },
            conversation_key: format!("conv-{label}"),
            content: MessageInput::from("initial prompt"),
            cwd: dir.path().to_string_lossy().into_owned(),
            instructions: None,
            settings: ExecutorSettings {
                runtime: Some(runtime.into()),
                ..Default::default()
            },
        };
        let admitted = backend
            .admit(
                request,
                None,
                Arc::new(TestBinding(CancellationToken::new())),
                inputs.clone(),
            )
            .expect("admit remote external");

        let live_protocols = active_acp_protocols.clone();
        let server_task = tokio::spawn(async move {
            let (read_half, mut write_half) = tokio::io::split(server_io);
            let mut reader = FrameReader::new(read_half);
            let start: ExternalClientFrame = reader.read_frame().await.unwrap().unwrap();
            let ExternalClientFrame::Start {
                supports_acp_protocol,
                ..
            } = start
            else {
                panic!("{label}: expected Start frame");
            };
            assert!(
                supports_acp_protocol,
                "{label}: modern Work Host must advertise supports_acp_protocol"
            );

            if let Some(version) = server_acp_version {
                write_frame(
                    &mut write_half,
                    &ExternalServerFrame::AcpProtocol { version },
                )
                .await
                .unwrap();
            }

            let mut saw_steer = false;
            let wait = tokio::time::timeout(
                std::time::Duration::from_millis(80),
                reader.read_frame::<ExternalClientFrame>(),
            )
            .await;
            if let Ok(Ok(Some(ExternalClientFrame::Steer { .. }))) = wait {
                saw_steer = true;
            }
            let observed_live_protocol = live_protocols.read().unwrap().get(&run_id).copied();
            write_frame(
                &mut write_half,
                &ExternalServerFrame::Completed(Outcome::Completed { message_id: None }),
            )
            .await
            .unwrap();
            (saw_steer, observed_live_protocol)
        });

        let settlement = admitted
            .execution
            .execute(
                Arc::new(TestCustody),
                Arc::new(NoopSink),
                CancellationToken::new(),
            )
            .await;
        assert!(
            matches!(settlement.result, Ok(Outcome::Completed { .. })),
            "{label}: unexpected outcome: {:?}",
            settlement.result
        );
        let (saw_steer, observed_live_protocol) = server_task.await.unwrap();
        assert_eq!(
            observed_live_protocol, server_acp_version,
            "{label}: live active_acp_protocols must reflect peer negotiated ACP version"
        );
        assert_eq!(
            backend.active_acp_protocol(run_id),
            None,
            "{label}: active_acp_protocols must be cleared after run finishes"
        );
        assert_eq!(
            saw_steer, expect_steer,
            "{label}: unexpected wire Steer frame behavior"
        );
        assert_eq!(
            inputs.taken.load(Ordering::SeqCst),
            usize::from(expect_steer),
            "{label}: unexpected take_steering consumption count"
        );
    }
}

fn local_runtime_path(resolved: &Path) -> PathBuf {
    maka_sandbox::policy_path_from_resolved(resolved)
        .map(|path| path.into_owned())
        .unwrap_or_else(|_| resolved.to_path_buf())
}

fn remote_scratch_cwd(
    root_dir: &Path,
    source_root: &str,
    session_id: &str,
    runtime: &str,
) -> PathBuf {
    let mut hash = Sha256::new();
    hash.update(source_root.as_bytes());
    hash.update(b"\0");
    hash.update(session_id.as_bytes());
    hash.update(b"\0");
    hash.update(runtime.as_bytes());
    let digest = hex::encode(hash.finalize());
    local_runtime_path(root_dir)
        .join("remote-external-cwd")
        .join(&digest[..24])
}

fn remote_workspace_guidance(work_host_name: &str, workspace_path: &str) -> String {
    format!(
        "Remote workspace mode: this session's real workspace is on computer '{work_host_name}' at '{workspace_path}'. Your current working directory on this inference computer is an empty scratch directory, NOT the user's project. Use the Maka MCP tools (Read, Write, Edit, Shell, exec, etc.) for ALL file reads, edits, searches, and commands on the user's workspace."
    )
}

async fn receive_remote_attachments<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut FrameReader<R>,
    dest_dir: &Path,
    manifests: &[RemoteAttachmentManifest],
    cancel: &CancellationToken,
) -> std::io::Result<(Vec<Value>, Vec<Value>, Vec<MaterializedFile>)> {
    if cancel.is_cancelled() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "remote attachment transfer cancelled",
        ));
    }
    if !manifests.is_empty() {
        tokio::fs::create_dir_all(dest_dir).await?;
    }
    let mut images = Vec::new();
    let mut files = Vec::new();
    let mut materialized_files = Vec::new();
    for (idx, meta) in manifests.iter().enumerate() {
        let filename = if meta.is_image {
            let ext = native_image_extension(&meta.mime_type).unwrap_or("bin");
            format!("image-{idx}.{ext}")
        } else {
            let safe = sanitize_attachment_filename(&meta.name);
            format!("{idx:02}-{safe}")
        };
        let path = dest_dir.join(filename);
        let bytes_written = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "remote attachment transfer cancelled",
                ));
            }
            res = reader.read_chunked_file(&path) => res?,
        };
        let path_str = local_runtime_path(&path).to_string_lossy().into_owned();
        if meta.is_image {
            images.push(serde_json::json!({
                "path": path_str,
                "mediaType": meta.mime_type,
            }));
        } else {
            let entry = MaterializedFile {
                name: meta.name.clone(),
                mime_type: meta.mime_type.clone(),
                bytes: bytes_written,
                path: path_str,
            };
            files.push(serde_json::to_value(&entry).expect("materialized file json"));
            materialized_files.push(entry);
        }
    }
    Ok((images, files, materialized_files))
}

pub(crate) async fn handle_external_stream(
    owner: Arc<Owner>,
    peer: RootStreamPeer,
    stream: RootStream,
    cancel: CancellationToken,
) {
    let (reader, writer) = tokio::io::split(stream);
    let mut reader = FrameReader::new(reader);
    let mut writer = writer;
    let start = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        frame = reader.read_frame::<ExternalClientFrame>() => match frame {
            Ok(Some(ExternalClientFrame::Start {
                session_id,
                runtime,
                model,
                effort,
                message,
                instructions,
                workspace_path,
                tool_definitions,
                attachments,
                history_delivery,
                supports_turn_usage_timing,
                supports_acp_protocol,
            })) => (
                session_id,
                runtime,
                model,
                effort,
                message,
                instructions,
                workspace_path,
                tool_definitions,
                attachments,
                history_delivery,
                supports_turn_usage_timing,
                supports_acp_protocol,
            ),
            _ => return,
        }
    };

    let (
        session_id,
        runtime,
        model,
        effort,
        mut message,
        instructions,
        workspace_path,
        tool_definitions,
        attachments,
        history_delivery,
        supports_turn_usage_timing,
        supports_acp_protocol,
    ) = start;

    let exec_guard = match admit_peer_execution(
        &owner.configuration,
        &peer,
        ShareTarget::External {
            runtime: runtime.clone(),
        },
        &cancel,
    )
    .await
    {
        Ok(guard) => guard,
        Err(message) => {
            let _ = write_frame_cancellable(
                &mut writer,
                &ExternalServerFrame::Failed {
                    message,
                    cancelled: false,
                },
                &cancel,
            )
            .await;
            return;
        }
    };
    let turn_cancel = exec_guard.token();

    // Startup errors write and flush directly before writer_task exists so biased cancel on
    // turn_cancel cannot race and drop the error frame.
    async fn send_startup_failure<W: tokio::io::AsyncWrite + Unpin>(
        writer: &mut W,
        message: String,
        cancelled: bool,
        cancel: &CancellationToken,
    ) {
        let _ = write_frame_cancellable(
            writer,
            &ExternalServerFrame::Failed { message, cancelled },
            cancel,
        )
        .await;
        if !cancel.is_cancelled() {
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(1), writer.shutdown()).await;
        }
    }

    let Some(external_owner) = owner.local_external_owner() else {
        send_startup_failure(
            &mut writer,
            "external agents are not enabled on this Host".into(),
            false,
            &turn_cancel,
        )
        .await;
        exec_guard.finish().await;
        return;
    };

    let isolation_key = peer.isolation_key();

    let state_root = match owner.store.owned_root() {
        Ok(root) => local_runtime_path(root.canonical_path()),
        Err(error) => {
            send_startup_failure(
                &mut writer,
                format!("state root unavailable: {error}"),
                false,
                &turn_cancel,
            )
            .await;
            exec_guard.finish().await;
            return;
        }
    };
    let scratch_cwd = remote_scratch_cwd(&state_root, &isolation_key, &session_id, &runtime);
    if let Err(error) = tokio::fs::create_dir_all(&scratch_cwd).await {
        send_startup_failure(
            &mut writer,
            format!("failed to prepare remote scratch directory: {error}"),
            false,
            &turn_cancel,
        )
        .await;
        exec_guard.finish().await;
        return;
    }

    let turn_attachments_dir = state_root
        .join("remote-external-tmp")
        .join(Uuid::new_v4().to_string());
    let (images, files, materialized_files) = match receive_remote_attachments(
        &mut reader,
        &turn_attachments_dir,
        &attachments,
        &turn_cancel,
    )
    .await
    {
        Ok(result) => result,
        Err(error) => {
            let cancelled = turn_cancel.is_cancelled();
            send_startup_failure(
                &mut writer,
                if cancelled {
                    "remote external turn cancelled".into()
                } else {
                    format!("failed to receive remote attachments: {error}")
                },
                cancelled,
                &turn_cancel,
            )
            .await;
            let _ = remove_materialized_dir(&turn_attachments_dir);
            exec_guard.finish().await;
            return;
        }
    };
    append_file_summary(&mut message, &materialized_files);

    let isolated = match maka_process::isolated::TaskOwner::prepare_live(
        &scratch_cwd,
        &state_root,
        &owner.helper,
        turn_cancel.child_token(),
    )
    .await
    {
        Ok(isolated) => isolated,
        Err(error) => {
            send_startup_failure(
                &mut writer,
                format!("failed to prepare isolated runner: {error}"),
                false,
                &turn_cancel,
            )
            .await;
            let _ = remove_materialized_dir(&turn_attachments_dir);
            exec_guard.finish().await;
            return;
        }
    };

    let (tx, mut rx) = mpsc::channel::<ExternalServerFrame>(128);
    let writer_cancel = turn_cancel.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            let frame = tokio::select! {
                biased;
                () = writer_cancel.cancelled() => break,
                next = rx.recv() => match next {
                    Some(frame) => frame,
                    None => break,
                }
            };
            if write_frame_cancellable(&mut writer, &frame, &writer_cancel)
                .await
                .is_err()
            {
                writer_cancel.cancel();
                break;
            }
        }
        if !writer_cancel.is_cancelled() {
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(1), writer.shutdown()).await;
        }
    });

    let finish_signal = CancellationToken::new();
    let steering_notify = Arc::new(Notify::new());
    let steering_queue: Arc<Mutex<VecDeque<Value>>> = Arc::new(Mutex::new(VecDeque::new()));
    type PendingToolMap = Arc<Mutex<BTreeMap<Uuid, oneshot::Sender<(Value, Option<Error>)>>>>;
    let pending_tools: PendingToolMap = Arc::new(Mutex::new(BTreeMap::new()));

    let reader_cancel = turn_cancel.clone();
    let reader_finish = finish_signal.clone();
    let reader_steer_notify = steering_notify.clone();
    let reader_steer_queue = steering_queue.clone();
    let reader_pending = pending_tools.clone();
    let steer_tmp_root = turn_attachments_dir.clone();
    let reader_task = tokio::spawn(async move {
        let mut steer_index = 0usize;
        loop {
            let frame = tokio::select! {
                biased;
                () = reader_cancel.cancelled() => break,
                res = reader.read_frame::<ExternalClientFrame>() => match res {
                    Ok(Some(frame)) => frame,
                    Ok(None) | Err(_) => {
                        reader_cancel.cancel();
                        break;
                    }
                }
            };
            match frame {
                ExternalClientFrame::ToolResult {
                    call_id,
                    value,
                    fatal_error,
                } => {
                    if let Some(reply) = reader_pending.lock().unwrap().remove(&call_id) {
                        let _ = reply.send((value, fatal_error.map(Error::Provider)));
                    }
                }
                ExternalClientFrame::Steer {
                    mut message,
                    attachments,
                } => {
                    let (imgs, fls, mat_files) = if !attachments.is_empty() {
                        steer_index += 1;
                        let dir = steer_tmp_root.join(format!("steer-{steer_index}"));
                        match receive_remote_attachments(
                            &mut reader,
                            &dir,
                            &attachments,
                            &reader_cancel,
                        )
                        .await
                        {
                            Ok(res) => res,
                            Err(error) => {
                                tracing::warn!(%error, "Failed to receive remote steering attachments");
                                reader_cancel.cancel();
                                break;
                            }
                        }
                    } else {
                        (Vec::new(), Vec::new(), Vec::new())
                    };
                    append_file_summary(&mut message, &mat_files);
                    reader_steer_queue
                        .lock()
                        .unwrap()
                        .push_back(serde_json::json!({
                            "message": message,
                            "images": imgs,
                            "files": fls,
                        }));
                    reader_steer_notify.notify_waiters();
                }
                ExternalClientFrame::FinishTurn => {
                    reader_finish.cancel();
                }
                ExternalClientFrame::Cancel => {
                    reader_cancel.cancel();
                    break;
                }
                ExternalClientFrame::Start { .. } => {}
            }
        }
        // Fail any still-pending MCP tool waits on disconnect.
        let waiters: Vec<_> = std::mem::take(&mut *reader_pending.lock().unwrap())
            .into_values()
            .collect();
        for waiter in waiters {
            let _ = waiter.send((
                serde_json::json!({"isError": true, "content": [{"type": "text", "text": "Remote work host disconnected"}]}),
                None,
            ));
        }
    });

    let invoke_tx = tx.clone();
    let invoke_pending = pending_tools.clone();
    let invoke_cancel = turn_cancel.clone();
    let proxy = RemoteToolProxy {
        definitions: tool_definitions,
        finish: finish_signal,
        invoke: Arc::new(move |name, arguments, call_cancel| {
            let tx = invoke_tx.clone();
            let pending = invoke_pending.clone();
            let turn_cancel = invoke_cancel.clone();
            Box::pin(async move {
                let call_id = Uuid::new_v4();
                let (reply_tx, reply_rx) = oneshot::channel();
                pending.lock().unwrap().insert(call_id, reply_tx);
                if tx
                    .send(ExternalServerFrame::ToolCall {
                        call_id,
                        name,
                        arguments,
                    })
                    .await
                    .is_err()
                {
                    pending.lock().unwrap().remove(&call_id);
                    return (
                        serde_json::json!({"isError": true, "content": [{"type": "text", "text": "Remote work host channel closed"}]}),
                        None,
                    );
                }
                tokio::select! {
                    biased;
                    res = reply_rx => res.unwrap_or_else(|_| (
                        serde_json::json!({"isError": true, "content": [{"type": "text", "text": "Remote tool response channel closed"}]}),
                        None,
                    )),
                    () = call_cancel.cancelled() => {
                        let _ = tx.send(ExternalServerFrame::ToolCancel { call_id }).await;
                        pending.lock().unwrap().remove(&call_id);
                        (
                            serde_json::json!({"isError": true, "content": [{"type": "text", "text": "Tool call cancelled"}]}),
                            None,
                        )
                    }
                    () = turn_cancel.cancelled() => {
                        let _ = tx.send(ExternalServerFrame::ToolCancel { call_id }).await;
                        pending.lock().unwrap().remove(&call_id);
                        (
                            serde_json::json!({"isError": true, "content": [{"type": "text", "text": "Remote turn cancelled"}]}),
                            None,
                        )
                    }
                }
            })
        }),
    };

    let work_host_name = match &peer {
        RootStreamPeer::Server { root_id, .. } => owner
            .remote_inference
            .peer_name(root_id)
            .unwrap_or_else(|| root_id.chars().take(8).collect()),
        RootStreamPeer::ModelShare { share_id, .. } => {
            format!("share:{}", share_id.chars().take(8).collect::<String>())
        }
    };
    let guidance = remote_workspace_guidance(&work_host_name, &workspace_path);
    let combined_instructions = match instructions.filter(|s| !s.trim().is_empty()) {
        Some(existing) => Some(format!("{guidance}\n\n{existing}")),
        None => Some(guidance),
    };
    let cumulative_usage = matches!(
        maka_agent_api::executor::ExternalRuntime::parse(&runtime),
        Ok(maka_agent_api::executor::ExternalRuntime::Native(
            maka_agent_api::executor::NativeRuntime::Antigravity
        ))
    );
    let output_sink = Arc::new(RemoteOutputSink {
        tx: tx.clone(),
        cumulative_usage,
        supports_turn_usage_timing,
        tokens: AtomicU64::new(0),
    });
    let on_acp_protocol: Option<crate::executor::external::AcpProtocolListener> =
        supports_acp_protocol.then(|| {
            let proto_tx = tx.clone();
            Box::new(move |version| {
                let _ = proto_tx.try_send(ExternalServerFrame::AcpProtocol { version });
            }) as crate::executor::external::AcpProtocolListener
        });
    let launch_cwd_str = scratch_cwd.to_string_lossy().into_owned();
    let result = external_owner
        .execute_remote(
            &isolation_key,
            &session_id,
            &runtime,
            model,
            effort,
            &launch_cwd_str,
            message,
            combined_instructions,
            images,
            files,
            proxy,
            history_delivery.unwrap_or(HistoryDelivery::InlineOnly),
            output_sink.clone(),
            steering_notify,
            steering_queue,
            on_acp_protocol,
            isolated,
            turn_cancel.clone(),
        )
        .await;

    let tokens = output_sink.tokens.load(Ordering::Relaxed);
    drop(output_sink);
    let result = if let RootStreamPeer::ModelShare { lease, .. } = &peer
        && let Err(message) = lease.record_tokens(tokens).await
    {
        tracing::error!(%message, "Remote external agent usage accounting failed");
        Err(Error::Unknown)
    } else {
        result
    };
    let final_frame = match result {
        Ok(outcome) => ExternalServerFrame::Completed(outcome),
        Err(error) => {
            let cancelled = matches!(error, Error::Cancelled | Error::ObservationRetired);
            ExternalServerFrame::Failed {
                message: error.to_string(),
                cancelled,
            }
        }
    };
    tokio::select! {
        biased;
        () = turn_cancel.cancelled() => {},
        _ = tx.send(final_frame) => {},
    }

    drop(tx);
    let _ = writer_task.await;
    turn_cancel.cancel();
    let _ = reader_task.await;
    exec_guard.finish().await;
    let _ = remove_materialized_dir(&turn_attachments_dir);
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn remote_scratch_cwd_and_local_runtime_path_strip_windows_verbatim_prefix() {
        let verbatim_root = Path::new(r"\\?\C:\Users\alice\AppData\Local\maka");
        assert_eq!(
            local_runtime_path(verbatim_root),
            PathBuf::from(r"C:\Users\alice\AppData\Local\maka")
        );
        let verbatim_unc = Path::new(r"\\?\UNC\server\share\maka");
        assert_eq!(
            local_runtime_path(verbatim_unc),
            PathBuf::from(r"\\server\share\maka")
        );
        let cwd = remote_scratch_cwd(verbatim_root, "peer-1", "sess-1", "claude");
        let cwd_str = cwd.to_string_lossy();
        assert!(
            !cwd_str.starts_with(r"\\?\"),
            "scratch cwd leaked verbatim prefix: {cwd_str}"
        );
        assert!(cwd_str.starts_with(r"C:\Users\alice\AppData\Local\maka\remote-external-cwd\"));
    }

    #[tokio::test]
    async fn receive_remote_attachments_strips_windows_verbatim_prefix_from_emitted_paths() {
        let temp = tempfile::tempdir().unwrap();
        let src_img = temp.path().join("src.png");
        let src_doc = temp.path().join("src.txt");
        std::fs::write(&src_img, b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(&src_doc, b"hello attachment").unwrap();

        let canonical_dest = std::fs::canonicalize(temp.path()).unwrap().join("recv");
        assert!(canonical_dest.to_string_lossy().starts_with(r"\\?\"));

        let (client, server) = tokio::io::duplex(64 * 1024);
        let src_img_clone = src_img.clone();
        let src_doc_clone = src_doc.clone();
        let writer_task = tokio::spawn(async move {
            let mut client = client;
            write_chunked_file(&mut client, &src_img_clone)
                .await
                .unwrap();
            write_chunked_file(&mut client, &src_doc_clone)
                .await
                .unwrap();
        });

        let manifests = vec![
            RemoteAttachmentManifest {
                name: "shot.png".into(),
                mime_type: "image/png".into(),
                is_image: true,
            },
            RemoteAttachmentManifest {
                name: "notes.txt".into(),
                mime_type: "text/plain".into(),
                is_image: false,
            },
        ];
        let mut reader = FrameReader::new(server);
        let cancel = CancellationToken::new();
        let (images, files, materialized) =
            receive_remote_attachments(&mut reader, &canonical_dest, &manifests, &cancel)
                .await
                .unwrap();
        writer_task.await.unwrap();

        assert_eq!(images.len(), 1);
        let img_path = images[0]["path"].as_str().unwrap();
        assert!(
            !img_path.starts_with(r"\\?\"),
            "image path leaked verbatim prefix: {img_path}"
        );
        assert!(Path::new(img_path).is_file());

        assert_eq!(files.len(), 1);
        let file_path = files[0]["path"].as_str().unwrap();
        assert!(
            !file_path.starts_with(r"\\?\"),
            "file path leaked verbatim prefix: {file_path}"
        );
        assert_eq!(materialized.len(), 1);
        assert_eq!(materialized[0].path, file_path);
        assert!(Path::new(file_path).is_file());
    }
}
