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
    EXTERNAL_CHANNEL,
    protocol::{ExternalClientFrame, ExternalServerFrame, RemoteAttachmentManifest},
    read_blob, read_frame, write_blob, write_frame,
};
use crate::{
    executor::{
        RecoveryDescriptor, TaskBinding,
        external::{
            HistoryDelivery, HostBoundTools, HostTools, Inputs, RemoteToolProxy,
            prepare_attachments, remove_materialized_dir,
        },
    },
    owner::Owner,
};
use futures_util::future::BoxFuture;
use maka_agent_facts::attachment::{native_image_extension, sanitize_attachment_filename};
use maka_agent_ports::executor::{
    Admitted, Error, Execution, Outcome, OutputSink, Request, RootSettlementOwner, Settlement,
};
use maka_host_runtime::application::{RootRouter, RootStream, RootStreamPeer};
use maka_plugin_core::operation::OperationCleanup;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct RemoteExternalBackend {
    pub host_root_id: String,
    pub router: Arc<dyn RootRouter>,
    pub package_id: String,
    pub activation: String,
}

impl RemoteExternalBackend {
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
        let history_delivery = HistoryDelivery::for_tools(&tools);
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
        let mut attachment_blobs: Vec<Vec<u8>> = Vec::new();
        for img in &materials.images {
            let bytes = tokio::fs::read(&img.path)
                .await
                .map_err(|e| Error::Provider(e.to_string()))?;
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
            attachment_blobs.push(bytes);
        }
        for file in &materials.files {
            let bytes = tokio::fs::read(&file.path)
                .await
                .map_err(|e| Error::Provider(e.to_string()))?;
            attachments_meta.push(RemoteAttachmentManifest {
                name: file.name.clone(),
                mime_type: file.mime_type.clone(),
                is_image: false,
            });
            attachment_blobs.push(bytes);
        }
        history_delivery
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

        let (mut reader, writer) = tokio::io::split(stream);
        let (tx, mut rx) = mpsc::channel::<(ExternalClientFrame, Vec<Vec<u8>>)>(64);
        let writer_task = tokio::spawn(async move {
            let mut writer = writer;
            while let Some((frame, blobs)) = rx.recv().await {
                if write_frame(&mut writer, &frame).await.is_err() {
                    break;
                }
                for blob in blobs {
                    if write_blob(&mut writer, &blob).await.is_err() {
                        return;
                    }
                }
            }
        });

        let start = ExternalClientFrame::Start {
            session_id: self.request.execution.session_id.clone(),
            runtime: self.runtime.clone(),
            model: self.request.settings.model.clone(),
            effort: self
                .request
                .settings
                .thinking_level
                .as_ref()
                .map(|e| e.as_str().to_owned()),
            native_session_id: None,
            message: std::mem::take(&mut materials.message),
            instructions: self.request.instructions.clone(),
            workspace_path: self.request.cwd.clone(),
            history_file_delivery: matches!(history_delivery, HistoryDelivery::File),
            tool_definitions: tools.definitions(),
            attachments: attachments_meta,
        };
        if tx.send((start, attachment_blobs)).await.is_err() {
            let _ = writer_task.await;
            self.binding.cleanup(OperationCleanup::Confirmed).await?;
            return Err(Error::Provider(
                "remote external stream closed before start".into(),
            ));
        }

        let finish_signal = tools.finish_signal();
        let active_calls: Arc<Mutex<BTreeMap<Uuid, CancellationToken>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let mut cancel_sent = false;
        let mut finish_sent = false;

        let outcome = loop {
            tokio::select! {
                biased;
                () = cancellation.cancelled(), if !cancel_sent => {
                    cancel_sent = true;
                    let _ = tx.send((ExternalClientFrame::Cancel, Vec::new())).await;
                }
                () = finish_signal.cancelled(), if !finish_sent => {
                    finish_sent = true;
                    let _ = tx.send((ExternalClientFrame::FinishTurn, Vec::new())).await;
                }
                ready = self.inputs.steering_ready(self.request.task_id), if !cancel_sent => {
                    if ready.is_ok()
                        && let Ok(Some(content)) = self.inputs.take_steering(self.request.task_id).await
                    {
                        let steer_dir = tempfile::tempdir().map_err(|e| Error::Provider(e.to_string()))?;
                        if let Ok(mut steer_materials) = prepare_attachments(
                            &artifacts,
                            &scope,
                            &content,
                            self.request.language,
                            &cancellation,
                            steer_dir.path(),
                        ).await {
                            let mut meta = Vec::new();
                            let mut blobs = Vec::new();
                            for img in &steer_materials.images {
                                if let Ok(bytes) = tokio::fs::read(&img.path).await {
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
                                    blobs.push(bytes);
                                }
                            }
                            for file in &steer_materials.files {
                                if let Ok(bytes) = tokio::fs::read(&file.path).await {
                                    meta.push(RemoteAttachmentManifest {
                                        name: file.name.clone(),
                                        mime_type: file.mime_type.clone(),
                                        is_image: false,
                                    });
                                    blobs.push(bytes);
                                }
                            }
                            let _ = tx.send((
                                ExternalClientFrame::Steer {
                                    message: std::mem::take(&mut steer_materials.message),
                                    attachments: meta,
                                },
                                blobs,
                            )).await;
                        }
                    }
                }
                frame = read_frame::<_, ExternalServerFrame>(&mut reader) => {
                    match frame {
                        Ok(Some(ExternalServerFrame::SessionBound { .. })) => {}
                        Ok(Some(ExternalServerFrame::Output(item))) => {
                            output.emit(item).await?;
                        }
                        Ok(Some(ExternalServerFrame::ToolCall { call_id, name, arguments })) => {
                            let call_cancel = cancellation.child_token();
                            active_calls.lock().unwrap().insert(call_id, call_cancel.clone());
                            settlement.pending_tools.fetch_add(1, Ordering::AcqRel);
                            let tools = tools.clone();
                            let tx = tx.clone();
                            let active_calls = active_calls.clone();
                            let settlement = settlement.clone();
                            tokio::spawn(async move {
                                let (value, fatal) = tools.invoke(name, arguments, call_cancel).await;
                                active_calls.lock().unwrap().remove(&call_id);
                                let _ = tx.send((
                                    ExternalClientFrame::ToolResult {
                                        call_id,
                                        value,
                                        fatal_error: fatal.map(|e| e.to_string()),
                                    },
                                    Vec::new(),
                                )).await;
                                settlement.pending_tools.fetch_sub(1, Ordering::AcqRel);
                                settlement.changed.notify_waiters();
                            });
                        }
                        Ok(Some(ExternalServerFrame::ToolCancel { call_id })) => {
                            if let Some(tok) = active_calls.lock().unwrap().get(&call_id) {
                                tok.cancel();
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
                            break Ok(Outcome::Cancelled {
                                reason: Some("Remote external agent disconnected".into()),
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

        drop(tx);
        let _ = writer_task.await;
        settlement.wait_drained().await;
        self.binding.cleanup(OperationCleanup::Confirmed).await?;
        if let Ok(ref outcome) = outcome {
            self.binding.closed(outcome.clone()).await?;
        }
        outcome
    }
}

struct RemoteOutputSink {
    tx: mpsc::Sender<ExternalServerFrame>,
}

impl OutputSink for RemoteOutputSink {
    fn emit(&self, output: maka_agent_facts::executor::Output) -> BoxFuture<'_, Result<(), Error>> {
        let tx = self.tx.clone();
        Box::pin(async move {
            tx.send(ExternalServerFrame::Output(output))
                .await
                .map_err(|_| Error::Cancelled)
        })
    }
}

fn remote_workspace_guidance(workspace_path: &str) -> String {
    format!(
        "IMPORTANT: You are running on a remote compute host to serve a workspace located on another computer (workspace path on the user's machine: {workspace_path}). Your local working directory is an empty scratch directory and does NOT contain the user's project files. Use the Maka MCP server tools (mcp_maka_exec / mcp_maka_wait / mcp_maka_AskUserQuestion / mcp__maka__*) for all workspace file reads, edits, searches, shell commands, and user interactions."
    )
}

fn materialize_remote_attachments(
    dir: &Path,
    manifests: &[RemoteAttachmentManifest],
    blobs: &[Vec<u8>],
) -> Result<(Vec<Value>, Vec<Value>), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut images = Vec::new();
    let mut files = Vec::new();
    for (idx, (manifest, bytes)) in manifests.iter().zip(blobs.iter()).enumerate() {
        let safe = sanitize_attachment_filename(&manifest.name);
        let ext = if manifest.is_image {
            native_image_extension(&manifest.mime_type)
        } else {
            None
        };
        let filename = match ext {
            Some(ext) if !safe.ends_with(&format!(".{ext}")) => format!("{idx}-{safe}.{ext}"),
            _ => format!("{idx}-{safe}"),
        };
        let path = dir.join(filename);
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        let path_str = path.to_string_lossy().into_owned();
        if manifest.is_image {
            images.push(serde_json::json!({
                "path": path_str,
                "mediaType": manifest.mime_type,
            }));
        } else {
            files.push(serde_json::json!({
                "name": manifest.name,
                "mimeType": manifest.mime_type,
                "bytes": bytes.len() as u64,
                "path": path_str,
            }));
        }
    }
    Ok((images, files))
}

pub(crate) async fn handle_external_stream(
    owner: Arc<Owner>,
    peer: RootStreamPeer,
    stream: RootStream,
    cancel: CancellationToken,
) {
    let (mut reader, writer) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<ExternalServerFrame>(64);
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(frame) = rx.recv().await {
            if write_frame(&mut writer, &frame).await.is_err() {
                break;
            }
        }
    });

    let policy = match owner.configuration.runtime_policy().await {
        Ok(snapshot) => snapshot.policy.remote_model_sharing,
        Err(error) => {
            let _ = tx
                .send(ExternalServerFrame::Failed {
                    message: format!("configuration unavailable: {error}"),
                    cancelled: false,
                })
                .await;
            drop(tx);
            let _ = writer_task.await;
            return;
        }
    };
    if !policy.allows_external(peer.co_located) {
        let _ = tx
            .send(ExternalServerFrame::Failed {
                message: "remote external agent sharing is disabled on this Host".into(),
                cancelled: false,
            })
            .await;
        drop(tx);
        let _ = writer_task.await;
        return;
    }

    let Some(external_owner) = owner.local_external_owner() else {
        let _ = tx
            .send(ExternalServerFrame::Failed {
                message: "no external agent runtimes are enabled on this Host".into(),
                cancelled: false,
            })
            .await;
        drop(tx);
        let _ = writer_task.await;
        return;
    };

    let start = match read_frame::<_, ExternalClientFrame>(&mut reader).await {
        Ok(Some(ExternalClientFrame::Start {
            session_id,
            runtime,
            model,
            effort,
            message,
            instructions,
            workspace_path,
            history_file_delivery,
            tool_definitions,
            attachments,
            ..
        })) => (
            session_id,
            runtime,
            model,
            effort,
            message,
            instructions,
            workspace_path,
            history_file_delivery,
            tool_definitions,
            attachments,
        ),
        _ => {
            drop(tx);
            let _ = writer_task.await;
            return;
        }
    };
    let (
        session_id,
        runtime,
        model,
        effort,
        message,
        instructions,
        workspace_path,
        history_file_delivery,
        tool_definitions,
        attachments,
    ) = start;

    let mut start_blobs = Vec::with_capacity(attachments.len());
    for _ in 0..attachments.len() {
        match read_blob(&mut reader).await {
            Ok(Some(blob)) => start_blobs.push(blob),
            _ => {
                drop(tx);
                let _ = writer_task.await;
                return;
            }
        }
    }

    let state_root = match owner.store.owned_root() {
        Ok(root) => root.canonical_path().to_path_buf(),
        Err(error) => {
            let _ = tx
                .send(ExternalServerFrame::Failed {
                    message: format!("state root unavailable: {error}"),
                    cancelled: false,
                })
                .await;
            drop(tx);
            let _ = writer_task.await;
            return;
        }
    };
    let scratch_hash = hex::encode(Sha256::digest(
        format!("{}:{}:{}", peer.root_id, session_id, runtime).as_bytes(),
    ));
    let scratch_cwd = state_root
        .join("remote-external-cwd")
        .join(&scratch_hash[..24]);
    if let Err(error) = tokio::fs::create_dir_all(&scratch_cwd).await {
        let _ = tx
            .send(ExternalServerFrame::Failed {
                message: format!("failed to prepare scratch cwd: {error}"),
                cancelled: false,
            })
            .await;
        drop(tx);
        let _ = writer_task.await;
        return;
    }

    let turn_attachments_dir = state_root
        .join("remote-external-tmp")
        .join(Uuid::new_v4().to_string());
    let (images, files) = if !attachments.is_empty() {
        match materialize_remote_attachments(&turn_attachments_dir, &attachments, &start_blobs) {
            Ok(pair) => pair,
            Err(error) => {
                let _ = tx
                    .send(ExternalServerFrame::Failed {
                        message: format!("failed to materialize remote attachments: {error}"),
                        cancelled: false,
                    })
                    .await;
                drop(tx);
                let _ = writer_task.await;
                return;
            }
        }
    } else {
        (Vec::new(), Vec::new())
    };

    let isolated = match maka_process::isolated::TaskOwner::prepare_live(
        &scratch_cwd,
        &state_root,
        &owner.helper,
        cancel.child_token(),
    )
    .await
    {
        Ok(isolated) => isolated,
        Err(error) => {
            let _ = remove_materialized_dir(&turn_attachments_dir);
            let _ = tx
                .send(ExternalServerFrame::Failed {
                    message: format!("failed to prepare remote task owner: {error}"),
                    cancelled: false,
                })
                .await;
            drop(tx);
            let _ = writer_task.await;
            return;
        }
    };

    let turn_cancel = cancel.child_token();
    let finish_signal = CancellationToken::new();
    let steering_notify = Arc::new(Notify::new());
    let steering_queue: Arc<Mutex<VecDeque<Value>>> = Arc::new(Mutex::new(VecDeque::new()));
    let pending_tools: Arc<Mutex<BTreeMap<Uuid, oneshot::Sender<(Value, Option<Error>)>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));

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
                res = read_frame::<_, ExternalClientFrame>(&mut reader) => match res {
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
                    message,
                    attachments,
                } => {
                    let mut blobs = Vec::with_capacity(attachments.len());
                    let mut ok = true;
                    for _ in 0..attachments.len() {
                        match read_blob(&mut reader).await {
                            Ok(Some(blob)) => blobs.push(blob),
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        reader_cancel.cancel();
                        break;
                    }
                    let (imgs, fls) = if !attachments.is_empty() {
                        steer_index += 1;
                        let dir = steer_tmp_root.join(format!("steer-{steer_index}"));
                        materialize_remote_attachments(&dir, &attachments, &blobs)
                            .unwrap_or_default()
                    } else {
                        (Vec::new(), Vec::new())
                    };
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
        history_file_delivery,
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

    let guidance = remote_workspace_guidance(&workspace_path);
    let combined_instructions = match instructions.filter(|s| !s.trim().is_empty()) {
        Some(existing) => Some(format!("{guidance}\n\n{existing}")),
        None => Some(guidance),
    };
    let output_sink: Arc<dyn OutputSink> = Arc::new(RemoteOutputSink { tx: tx.clone() });
    let launch_cwd_str = scratch_cwd.to_string_lossy().into_owned();
    let result = external_owner
        .execute_remote(
            &peer.root_id,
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
            output_sink,
            steering_notify,
            steering_queue,
            isolated,
            turn_cancel.clone(),
        )
        .await;

    match result {
        Ok(outcome) => {
            let _ = tx.send(ExternalServerFrame::Completed(outcome)).await;
        }
        Err(error) => {
            let cancelled = matches!(error, Error::Cancelled | Error::ObservationRetired);
            let _ = tx
                .send(ExternalServerFrame::Failed {
                    message: error.to_string(),
                    cancelled,
                })
                .await;
        }
    }

    turn_cancel.cancel();
    let _ = reader_task.await;
    drop(tx);
    let _ = writer_task.await;
    if turn_attachments_dir.exists() {
        let _ = remove_materialized_dir(&turn_attachments_dir);
    }
}
