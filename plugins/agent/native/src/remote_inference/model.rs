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
    FrameReader, MODEL_CATALOG_CHANNEL, MODEL_CHANNEL, PeerCatalog, admit_peer_execution,
    protocol::{
        Discovery, ModelClientFrame, ModelServerFrame, RemoteGeneratedImageMeta,
        RemoteGeneratedImageResponse, RemotePreparedModel,
    },
    resolve_peer_scope, sanitize_remote_error_message, write_blob_cancellable, write_frame,
    write_frame_cancellable,
};
use crate::owner::Owner;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use futures_util::future::BoxFuture;
use maka_agent_api::contract::ModelChoice;
use maka_agent_engine::ModelSource;
use maka_agent_facts::{
    configuration::ModelSelection,
    execution::ThinkingLevel,
    executor::BackendPreference,
    model::{
        ModelEvent, ToolInput,
        error::ModelError,
        prompt::{AssistantPart, ContentPart, FileData, Message, Prompt, ToolOutput},
        prompt_source::source::{
            AssistantRecipe, ChargedBuffer, ContentRecipe, JsonSource, MessageRecipe, RecipeSource,
            SourceBudget, SourceBytes, TextEncoding, TextSource, ToolInputRecipe, ToolOutputRecipe,
            ToolResultRecipe,
        },
    },
    tools::ProviderToolProtocol,
};
use maka_agent_ports::model::Emission;
use maka_host_runtime::application::{
    PeerRootSummary, RootRouter, RootStream, RootStreamPeer, ShareTarget,
};
use maka_model::{
    ModelRequest, RemoteModelDispatch, RemoteModelDispatcher,
    image_generation::{
        AspectRatio, GeneratedImage, ImageBackground, ImageGenerationResponse, ImageInputBytes,
        ImageQuality,
    },
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const CATALOG_REPLACEMENT_TIMEOUT: Duration = Duration::from_secs(10);
const BLOB_PREFIX: &str = "__maka_remote_blob__:";

pub(crate) struct RemoteModelClient {
    router: Arc<dyn RootRouter>,
}

impl RemoteModelClient {
    pub(crate) fn new(router: Arc<dyn RootRouter>) -> Arc<Self> {
        Arc::new(Self { router })
    }
}

impl RemoteModelDispatcher for RemoteModelClient {
    fn execute(&self, dispatch: RemoteModelDispatch) -> BoxFuture<'static, Result<(), ModelError>> {
        let router = self.router.clone();
        Box::pin(async move { execute_remote_model(router, dispatch).await })
    }
}

fn stamp_preference(pref: &mut BackendPreference, root_id: &str) {
    match pref {
        BackendPreference::Model { host_root_id, .. } => {
            *host_root_id = Some(root_id.to_owned());
        }
        BackendPreference::Executor { selection } => {
            selection.host_root_id = Some(root_id.to_owned());
        }
    }
}

fn stamp_choice(mut choice: ModelChoice, root_id: &str, host_name: &str) -> ModelChoice {
    choice.host_root_id = Some(root_id.to_owned());
    choice.host_name = Some(host_name.to_owned());
    stamp_preference(&mut choice.selection, root_id);
    for alias in &mut choice.aliases {
        stamp_preference(alias, root_id);
    }
    choice
}

pub(super) async fn watch_peer_catalog(
    router: &Arc<dyn RootRouter>,
    peer: &PeerRootSummary,
    catalog: &watch::Sender<Option<PeerCatalog>>,
    changes: &watch::Sender<()>,
) -> Result<(), String> {
    loop {
        let open = async {
            let channel = if peer.root_id.starts_with("share:") {
                MODEL_CATALOG_CHANNEL
            } else {
                MODEL_CHANNEL
            };
            let mut stream = router
                .open_stream(&peer.root_id, channel)
                .await
                .map_err(|e| e.to_string())?;
            write_frame(&mut stream, &ModelClientFrame::WatchCatalog)
                .await
                .map_err(|e| e.to_string())?;
            let mut reader = FrameReader::new(stream);
            let frame = reader
                .read_frame::<ModelServerFrame>()
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>((reader, frame))
        };
        let (mut reader, mut frame) = tokio::time::timeout(Duration::from_secs(3), open)
            .await
            .map_err(|_| "Peer model catalog fetch timed out")??;
        loop {
            match frame {
                Some(ModelServerFrame::Catalog {
                    native,
                    external,
                    discovery,
                }) => {
                    let choices = native
                        .into_iter()
                        .chain(external)
                        .map(|c| stamp_choice(c, &peer.root_id, &peer.name))
                        .collect();
                    catalog.send_replace(Some(PeerCatalog::new(choices, discovery)));
                    changes.send_replace(());
                }
                Some(ModelServerFrame::CatalogRetired) => {
                    catalog.send_replace(None);
                    changes.send_replace(());
                    let next = tokio::time::timeout(
                        CATALOG_REPLACEMENT_TIMEOUT,
                        reader.read_frame::<ModelServerFrame>(),
                    )
                    .await;
                    match next {
                        Ok(Ok(Some(ModelServerFrame::CatalogReplaced))) => break,
                        Err(_) | Ok(Ok(None)) => return Ok(()),
                        Ok(Err(error)) => return Err(error.to_string()),
                        Ok(Ok(Some(_))) => {
                            return Err("unexpected frame after peer catalog retirement".into());
                        }
                    }
                }
                Some(ModelServerFrame::Error(error)) => return Err(error.to_string()),
                None => return Ok(()),
                _ => return Err("remote peer returned unexpected catalog response".into()),
            }
            frame = reader.read_frame().await.map_err(|e| e.to_string())?;
        }
    }
}

pub(crate) async fn prepare_remote_model(
    router: &Arc<dyn RootRouter>,
    host_root_id: &str,
    connection_id: &str,
    model_id: &str,
    service_tier: Option<String>,
    thinking_level: Option<ThinkingLevel>,
    session_id: &str,
) -> Result<RemotePreparedModel, String> {
    let stream = router
        .open_stream(host_root_id, MODEL_CHANNEL)
        .await
        .map_err(|error| error.to_string())?;
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = FrameReader::new(reader);
    write_frame(
        &mut writer,
        &ModelClientFrame::PrepareModel {
            connection_id: connection_id.to_owned(),
            model_id: model_id.to_owned(),
            service_tier,
            thinking_level,
            session_id: session_id.to_owned(),
            supports_openai_compatible_responses: true,
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    match reader
        .read_frame::<ModelServerFrame>()
        .await
        .map_err(|error| error.to_string())?
    {
        Some(ModelServerFrame::PreparedModel(Ok(prepared))) => Ok(*prepared),
        Some(ModelServerFrame::PreparedModel(Err(error))) => Err(error),
        Some(ModelServerFrame::Error(error)) => Err(error.to_string()),
        _ => Err("remote peer returned unexpected model preparation response".into()),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn generate_remote_image(
    router: &Arc<dyn RootRouter>,
    host_root_id: &str,
    connection_id: &str,
    model_id: &str,
    prompt: &str,
    reference_images: Vec<ImageInputBytes>,
    mask: Option<ImageInputBytes>,
    aspect_ratio: Option<AspectRatio>,
    quality: Option<ImageQuality>,
    background: Option<ImageBackground>,
    cancellation: &CancellationToken,
) -> Result<(RemoteGeneratedImageResponse, ImageGenerationResponse), String> {
    let stream = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err("cancelled".into()),
        res = router.open_stream(host_root_id, MODEL_CHANNEL) => res.map_err(|e| e.to_string())?,
    };
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = FrameReader::new(reader);
    let reference_mimes = reference_images
        .iter()
        .map(|img| img.mime_type.clone())
        .collect();
    let has_mask = mask.is_some();
    let mask_mime = mask.as_ref().map(|m| m.mime_type.clone());
    write_frame(
        &mut writer,
        &ModelClientFrame::GenerateImage {
            connection_id: connection_id.to_owned(),
            model_id: model_id.to_owned(),
            prompt: prompt.to_owned(),
            reference_mimes,
            has_mask,
            mask_mime,
            aspect_ratio,
            quality,
            background,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    for img in &reference_images {
        write_blob_cancellable(&mut writer, &img.bytes, cancellation)
            .await
            .map_err(|e| e.to_string())?;
    }
    if let Some(mask) = &mask {
        write_blob_cancellable(&mut writer, &mask.bytes, cancellation)
            .await
            .map_err(|e| e.to_string())?;
    }
    let response = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                write_frame(&mut writer, &ModelClientFrame::Cancel),
            )
            .await;
            return Err("cancelled".into());
        }
        frame = reader.read_frame::<ModelServerFrame>() => {
            frame.map_err(|e| e.to_string())?
        }
    };
    match response {
        Some(ModelServerFrame::GeneratedImages(Ok(meta))) => {
            let mut images = Vec::with_capacity(meta.images.len());
            for item in &meta.images {
                let bytes = tokio::select! {
                    biased;
                    () = cancellation.cancelled() => {
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(1),
                            write_frame(&mut writer, &ModelClientFrame::Cancel),
                        )
                        .await;
                        return Err("cancelled".into());
                    }
                    blob = reader.read_blob() => blob
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "remote image stream truncated".to_owned())?,
                };
                images.push(GeneratedImage {
                    bytes,
                    mime_type: item.mime_type.clone(),
                    width: item.width as usize,
                    height: item.height as usize,
                    revised_prompt: item.revised_prompt.clone(),
                });
            }
            let text = meta.text.clone();
            Ok((meta, ImageGenerationResponse { images, text }))
        }
        Some(ModelServerFrame::GeneratedImages(Err(err))) => Err(err),
        Some(ModelServerFrame::Error(err)) => Err(err.to_string()),
        _ => Err("remote peer returned unexpected image generation response".into()),
    }
}

/// Provider-side session of a remote request: conversations of one peer must
/// not share it.
fn provider_session(isolation_key: &str, conversation_id: Option<uuid::Uuid>) -> String {
    match conversation_id {
        Some(id) => format!("remote:{isolation_key}:{id}"),
        None => format!("remote:{isolation_key}"),
    }
}

async fn execute_remote_model(
    router: Arc<dyn RootRouter>,
    dispatch: RemoteModelDispatch,
) -> Result<(), ModelError> {
    let RemoteModelDispatch {
        route,
        request,
        conversation_id,
        events,
        cancellation,
    } = dispatch;
    let (messages, media_blobs) = materialize_prompt_messages(&request.prompt).await?;
    let stream = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(ModelError::Cancelled),
        opened = router.open_stream(&route.host_root_id, MODEL_CHANNEL) => {
            opened.map_err(|error| ModelError::Adapter(format!("remote host unavailable: {error}")))?
        }
    };
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = FrameReader::new(reader);
    let media_count = u32::try_from(media_blobs.len())
        .map_err(|_| ModelError::Adapter("too many media attachments in prompt".into()))?;
    let tools = request.tools.iter().map(|t| (**t).clone()).collect();
    let start = ModelClientFrame::StreamStart {
        connection_id: route.connection_id,
        model_id: request.provider.model,
        service_tier: route.service_tier,
        expected_route_fingerprint: route.route_fingerprint,
        conversation_id,
        operation: request.operation,
        language: request.language,
        messages,
        media_count,
        tools,
        tool_choice: request.tool_choice,
        provider_options: request.provider_options,
        max_output_tokens: request.max_output_tokens,
    };
    write_frame(&mut writer, &start)
        .await
        .map_err(|error| ModelError::Adapter(format!("remote model send failed: {error}")))?;
    for blob in &media_blobs {
        write_blob_cancellable(&mut writer, blob, &cancellation)
            .await
            .map_err(|error| {
                if cancellation.is_cancelled() {
                    ModelError::Cancelled
                } else {
                    ModelError::Adapter(format!("remote media send failed: {error}"))
                }
            })?;
    }
    let cancel_done = CancellationToken::new();
    let cancel_signal = cancellation.clone();
    let cancel_stop = cancel_done.clone();
    let cancel_task = tokio::spawn(async move {
        tokio::select! {
            biased;
            () = cancel_stop.cancelled() => {}
            () = cancel_signal.cancelled() => {
                let _ = write_frame(&mut writer, &ModelClientFrame::Cancel).await;
                let _ = writer.shutdown().await;
            }
        }
    });
    let outcome = loop {
        let frame = tokio::select! {
            biased;
            () = cancellation.cancelled() => break Err(ModelError::Cancelled),
            frame = reader.read_frame::<ModelServerFrame>() => match frame {
                Ok(Some(frame)) => frame,
                Ok(None) => break Err(ModelError::Adapter("remote model stream closed unexpectedly".into())),
                Err(error) => break Err(ModelError::Adapter(format!("remote model stream error: {error}"))),
            }
        };
        match frame {
            ModelServerFrame::Event(event) => {
                events.emit(Emission::from(*event)).await?;
            }
            ModelServerFrame::Done => break Ok(()),
            ModelServerFrame::Error(error) => break Err(error),
            _ => {
                break Err(ModelError::Adapter(
                    "unexpected frame on remote model stream".into(),
                ));
            }
        }
    };
    cancel_done.cancel();
    let _ = cancel_task.await;
    outcome
}

fn compute_route_fingerprint(
    adapter: &str,
    protocol: &maka_agent_facts::model::request::ProviderKind,
    base_url: &str,
) -> String {
    let mut hash = Sha256::new();
    hash.update(adapter.as_bytes());
    hash.update(b"\0");
    hash.update(serde_json::to_vec(protocol).unwrap_or_default());
    hash.update(b"\0");
    hash.update(base_url.as_bytes());
    hex::encode(hash.finalize())
}

fn sanitize_model_error(error: ModelError) -> ModelError {
    match error {
        ModelError::Http { status, message } => ModelError::Http {
            status,
            message: message.map(|m| sanitize_remote_error_message(&m)),
        },
        ModelError::RequestEncodingRejected {
            encoding,
            status,
            message,
        } => ModelError::RequestEncodingRejected {
            encoding,
            status,
            message: message.map(|m| sanitize_remote_error_message(&m)),
        },
        ModelError::Adapter(message) => {
            ModelError::Adapter(sanitize_remote_error_message(&message))
        }
        ModelError::LocalAuthorization(message) => {
            ModelError::LocalAuthorization(sanitize_remote_error_message(&message))
        }
        ModelError::ImageInputRejected {
            message,
            index,
            replay_safe,
            status,
            code,
        } => ModelError::ImageInputRejected {
            message: sanitize_remote_error_message(&message),
            index,
            replay_safe,
            status,
            code,
        },
        ModelError::Provider(failure) => {
            let reason = failure.reason();
            let clean = sanitize_remote_error_message(failure.message());
            let mut next = maka_agent_facts::model::error::ProviderFailure::new(
                reason,
                clean,
                failure.replay_safe(),
                failure.retry_at_unix_ms(),
            );
            next = next
                .with_diagnostic(failure.status(), failure.code().map(str::to_owned))
                .with_retained_output(failure.retained_output_safe());
            ModelError::Provider(next)
        }
        other => other,
    }
}

async fn collect_scoped_external_choices(
    owner: &Owner,
    scope: &maka_agent_facts::configuration::policy::ShareScope,
    read: crate::executor::CatalogRead,
    cancel: &CancellationToken,
) -> (Vec<ModelChoice>, Discovery) {
    if !scope.allows_any_external() {
        return (Vec::new(), Discovery::Ready);
    }
    if let Some(selected) = scope.selected_external_runtimes() {
        let mut all_choices = Vec::new();
        let mut any_refreshing = false;
        let mut any_failed = false;
        for runtime in selected {
            match owner.external_choices(Some(runtime), read, cancel).await {
                Ok((choices, refreshing, failed)) => {
                    all_choices.extend(choices);
                    any_refreshing |= refreshing;
                    any_failed |= failed;
                }
                Err(error) => {
                    tracing::warn!(runtime = %runtime, %error, "Scoped remote external catalog unavailable");
                    any_failed = true;
                }
            }
        }
        let discovery = if any_refreshing {
            Discovery::Refreshing
        } else if any_failed {
            Discovery::Failed
        } else {
            Discovery::Ready
        };
        return (all_choices, discovery);
    }
    match owner.external_choices(None, read, cancel).await {
        Ok((choices, true, _)) => (choices, Discovery::Refreshing),
        Ok((choices, false, true)) => (choices, Discovery::Failed),
        Ok((choices, false, false)) => (choices, Discovery::Ready),
        Err(error) => {
            tracing::warn!(%error, "Remote external catalog unavailable");
            (Vec::new(), Discovery::Failed)
        }
    }
}

async fn publish_catalog(
    owner: Arc<Owner>,
    peer: RootStreamPeer,
    writer: &mut tokio::io::WriteHalf<RootStream>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    use crate::executor::CatalogRead;

    let mut settings = owner
        .configuration
        .subscribe_changes()
        .ok_or("configuration closed")?;
    let mut lease_changes = match &peer {
        RootStreamPeer::ModelShare { lease, .. } => Some(lease.subscribe_changes()),
        RootStreamPeer::Server { .. } => None,
    };
    let mut probes = owner.executors.external_catalog_changes();
    let replacement = owner
        .remote_inference
        .registrations
        .lock()
        .unwrap()
        .as_ref()
        .map(|(model, _)| model.replaced())
        .ok_or("agent retired")?;
    let mut read = CatalogRead::Refresh;
    loop {
        settings.borrow_and_update();
        if let Some(lease_rx) = &mut lease_changes {
            lease_rx.borrow_and_update();
        }
        let snapshot = async {
            let scope = resolve_peer_scope(&owner.configuration, &peer).await?;
            let native = if scope.allows_any_models() {
                owner
                    .native_choices()
                    .await?
                    .into_iter()
                    .filter(|choice| match &choice.selection {
                        BackendPreference::Model {
                            connection_id,
                            model_id,
                            ..
                        } => scope.allows_model(connection_id, model_id),
                        BackendPreference::Executor { .. } => false,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let (external, discovery) =
                collect_scoped_external_choices(&owner, &scope, read, cancel).await;
            Ok::<_, String>(ModelServerFrame::Catalog {
                native,
                external,
                discovery,
            })
        };
        let frame = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            () = owner.retiring.cancelled() => break,
            frame = snapshot => frame?,
        };
        let lease_dirty = lease_changes
            .as_ref()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false));
        if lease_dirty || settings.has_changed().map_err(|e| e.to_string())? {
            read = CatalogRead::Refresh;
            continue;
        }
        write_frame_cancellable(writer, &frame, cancel)
            .await
            .map_err(|e| e.to_string())?;
        read = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            () = owner.retiring.cancelled() => break,
            changed = settings.changed() => {
                changed.map_err(|e| e.to_string())?;
                CatalogRead::Refresh
            }
            changed = async {
                match &mut lease_changes {
                    Some(rx) => rx.changed().await,
                    None => std::future::pending().await,
                }
            } => {
                changed.map_err(|e| e.to_string())?;
                CatalogRead::Refresh
            }
            changed = probes.changed() => changed.map_err(|e| e.to_string())?,
        };
    }
    drop(owner);
    write_frame_cancellable(writer, &ModelServerFrame::CatalogRetired, cancel)
        .await
        .map_err(|e| e.to_string())?;
    if let Ok(true) = tokio::time::timeout(CATALOG_REPLACEMENT_TIMEOUT, replacement).await {
        write_frame_cancellable(writer, &ModelServerFrame::CatalogReplaced, cancel)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(crate) async fn handle_model_stream(
    owner: Arc<Owner>,
    peer: RootStreamPeer,
    stream: RootStream,
    cancel: CancellationToken,
) {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = FrameReader::new(reader);
    let request = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        frame = reader.read_frame::<ModelClientFrame>() => match frame {
            Ok(Some(frame)) => frame,
            _ => return,
        }
    };
    if matches!(request, ModelClientFrame::WatchCatalog) {
        let catalog_cancel = cancel.child_token();
        let read_cancel = catalog_cancel.clone();
        let reader_task = tokio::spawn(async move {
            tokio::select! {
                biased;
                () = read_cancel.cancelled() => {},
                _ = reader.read_frame::<ModelClientFrame>() => {
                    read_cancel.cancel();
                }
            }
        });
        if let Err(error) = publish_catalog(owner, peer, &mut writer, &catalog_cancel).await {
            tracing::debug!(%error, "Peer catalog publication ended");
        }
        catalog_cancel.cancel();
        let _ = reader_task.await;
        return;
    }
    let isolation_key = peer.isolation_key();
    match request {
        ModelClientFrame::PrepareModel {
            connection_id,
            model_id,
            service_tier,
            thinking_level,
            session_id,
            supports_openai_compatible_responses,
        } => {
            let scope = match resolve_peer_scope(&owner.configuration, &peer).await {
                Ok(scope) => scope,
                Err(message) => {
                    let _ = write_frame_cancellable(
                        &mut writer,
                        &ModelServerFrame::PreparedModel(Err(message)),
                        &cancel,
                    )
                    .await;
                    return;
                }
            };
            if !scope.allows_model(&connection_id, &model_id) {
                let _ = write_frame_cancellable(
                    &mut writer,
                    &ModelServerFrame::PreparedModel(Err(
                        "remote model is not authorized for this peer".into(),
                    )),
                    &cancel,
                )
                .await;
                return;
            }
            let result = prepare_local_for_remote(
                &owner,
                connection_id,
                model_id,
                service_tier,
                thinking_level,
                session_id,
                supports_openai_compatible_responses,
            )
            .await;
            let _ = write_frame_cancellable(
                &mut writer,
                &ModelServerFrame::PreparedModel(result.map(Box::new)),
                &cancel,
            )
            .await;
        }
        ModelClientFrame::StreamStart {
            connection_id,
            model_id,
            service_tier,
            expected_route_fingerprint,
            conversation_id,
            operation,
            language,
            mut messages,
            media_count,
            tools,
            tool_choice,
            provider_options,
            max_output_tokens,
        } => {
            let exec_guard = match admit_peer_execution(
                &owner.configuration,
                &peer,
                ShareTarget::Model {
                    connection_id: connection_id.clone(),
                    model_id: model_id.clone(),
                },
                &cancel,
            )
            .await
            {
                Ok(guard) => guard,
                Err(message) => {
                    let _ = write_frame_cancellable(
                        &mut writer,
                        &ModelServerFrame::Error(ModelError::Adapter(message)),
                        &cancel,
                    )
                    .await;
                    return;
                }
            };
            let exec_cancel = exec_guard.token();
            let mut blobs = Vec::with_capacity(media_count as usize);
            for _ in 0..media_count {
                let blob = tokio::select! {
                    biased;
                    () = exec_cancel.cancelled() => {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            write_frame(
                                &mut writer,
                                &ModelServerFrame::Error(ModelError::Cancelled),
                            ),
                        )
                        .await;
                        exec_guard.finish().await;
                        return;
                    }
                    res = reader.read_blob() => match res {
                        Ok(Some(blob)) => blob,
                        _ => {
                            exec_guard.finish().await;
                            return;
                        }
                    }
                };
                blobs.push(blob);
            }
            hydrate_message_blobs(&mut messages, &blobs);
            let cancel_watcher = exec_cancel.clone();
            let reader_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        () = cancel_watcher.cancelled() => break,
                        frame = reader.read_frame::<ModelClientFrame>() => match frame {
                            Ok(Some(ModelClientFrame::Cancel)) | Ok(None) | Err(_) => {
                                cancel_watcher.cancel();
                                break;
                            }
                            Ok(Some(_)) => {}
                        }
                    }
                }
            });
            let selection = ModelSelection {
                host_root_id: None,
                service_tier,
                connection_id,
                model_id,
            };
            let source = match crate::model::Source::select(
                owner.configuration.clone(),
                owner.catalog.clone(),
                owner.credentials_clone(),
                selection,
                None,
                provider_session(&isolation_key, conversation_id),
                owner.source_revision_clone(),
            )
            .await
            {
                Ok(source) => source,
                Err(error) => {
                    tracing::warn!(%error, "Remote model selection failed");
                    let _ = write_frame_cancellable(
                        &mut writer,
                        &ModelServerFrame::Error(ModelError::Adapter(
                            sanitize_remote_error_message(&error.to_string()),
                        )),
                        &exec_cancel,
                    )
                    .await;
                    exec_cancel.cancel();
                    let _ = reader_task.await;
                    exec_guard.finish().await;
                    return;
                }
            };
            if let Some(expected_fp) = expected_route_fingerprint.as_deref() {
                let actual_fp = compute_route_fingerprint(
                    &source.accepted.route.adapter,
                    &source.accepted.route.protocol,
                    &source.accepted.route.base_url,
                );
                if actual_fp != expected_fp {
                    let _ = write_frame_cancellable(
                        &mut writer,
                        &ModelServerFrame::Error(ModelError::Adapter(
                            "remote model route changed since preparation".into(),
                        )),
                        &exec_cancel,
                    )
                    .await;
                    exec_cancel.cancel();
                    let _ = reader_task.await;
                    exec_guard.finish().await;
                    return;
                }
            }
            let prepared = match source.capture().await {
                Ok(prepared) => prepared,
                Err(error) => {
                    tracing::warn!(%error, "Remote model capture failed");
                    let _ = write_frame_cancellable(
                        &mut writer,
                        &ModelServerFrame::Error(ModelError::Adapter(
                            sanitize_remote_error_message(&error.to_string()),
                        )),
                        &exec_cancel,
                    )
                    .await;
                    exec_cancel.cancel();
                    let _ = reader_task.await;
                    exec_guard.finish().await;
                    return;
                }
            };
            let prompt = Prompt::from_messages(messages);
            let model_request = ModelRequest {
                operation,
                language,
                provider: prepared.provider,
                prompt,
                tools: tools.into_iter().map(Arc::new).collect(),
                tool_choice,
                provider_options,
                max_output_tokens,
            };
            let conversation = conversation_id.map(|id| {
                owner
                    .remote_inference
                    .get_or_create_conversation(&isolation_key, id)
            });
            let stream_result = owner
                .model_executor()
                .stream_in_conversation(model_request, exec_cancel.clone(), conversation)
                .await;
            match stream_result {
                Ok(mut model_stream) => {
                    let mut failed = false;
                    while let Some(item) = model_stream.next().await {
                        match item {
                            Ok(emission) => {
                                if let ModelEvent::Finished { usage, .. } = &emission.event
                                    && let RootStreamPeer::ModelShare { lease, .. } = &peer
                                    && let Err(message) =
                                        lease.record_tokens(usage.total_tokens()).await
                                {
                                    tracing::error!(%message, "Remote model usage accounting failed");
                                    let _ = write_frame_cancellable(
                                        &mut writer,
                                        &ModelServerFrame::Error(ModelError::Adapter(
                                            "model share usage accounting failed".into(),
                                        )),
                                        &exec_cancel,
                                    )
                                    .await;
                                    failed = true;
                                    break;
                                }
                                if write_frame_cancellable(
                                    &mut writer,
                                    &ModelServerFrame::Event(Box::new(emission.event)),
                                    &exec_cancel,
                                )
                                .await
                                .is_err()
                                {
                                    failed = true;
                                    break;
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "Remote model stream failed");
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(200),
                                    write_frame(
                                        &mut writer,
                                        &ModelServerFrame::Error(sanitize_model_error(error)),
                                    ),
                                )
                                .await;
                                failed = true;
                                break;
                            }
                        }
                    }
                    if !failed {
                        let _ = write_frame_cancellable(
                            &mut writer,
                            &ModelServerFrame::Done,
                            &exec_cancel,
                        )
                        .await;
                    }
                    let _ = model_stream.cancel_and_wait().await;
                }
                Err(error) => {
                    tracing::warn!(%error, "Remote model stream startup failed");
                    let _ = tokio::time::timeout(
                        Duration::from_millis(200),
                        write_frame(
                            &mut writer,
                            &ModelServerFrame::Error(sanitize_model_error(error)),
                        ),
                    )
                    .await;
                }
            }
            exec_cancel.cancel();
            let _ = reader_task.await;
            exec_guard.finish().await;
        }
        ModelClientFrame::GenerateImage {
            connection_id,
            model_id,
            prompt,
            reference_mimes,
            has_mask,
            mask_mime,
            aspect_ratio,
            quality,
            background,
        } => {
            let exec_guard = match admit_peer_execution(
                &owner.configuration,
                &peer,
                ShareTarget::Model {
                    connection_id: connection_id.clone(),
                    model_id: model_id.clone(),
                },
                &cancel,
            )
            .await
            {
                Ok(guard) => guard,
                Err(message) => {
                    let _ = write_frame_cancellable(
                        &mut writer,
                        &ModelServerFrame::GeneratedImages(Err(message)),
                        &cancel,
                    )
                    .await;
                    return;
                }
            };
            let exec_cancel = exec_guard.token();
            let mut reference_images = Vec::with_capacity(reference_mimes.len());
            for mime_type in reference_mimes {
                let bytes = tokio::select! {
                    biased;
                    () = exec_cancel.cancelled() => {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            write_frame(
                                &mut writer,
                                &ModelServerFrame::GeneratedImages(Err(
                                    "remote image generation cancelled".into(),
                                )),
                            ),
                        )
                        .await;
                        exec_guard.finish().await;
                        return;
                    }
                    res = reader.read_blob() => match res {
                        Ok(Some(bytes)) => bytes,
                        _ => {
                            exec_guard.finish().await;
                            return;
                        }
                    }
                };
                reference_images.push(ImageInputBytes { bytes, mime_type });
            }
            let mask = if has_mask {
                let bytes = tokio::select! {
                    biased;
                    () = exec_cancel.cancelled() => {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            write_frame(
                                &mut writer,
                                &ModelServerFrame::GeneratedImages(Err(
                                    "remote image generation cancelled".into(),
                                )),
                            ),
                        )
                        .await;
                        exec_guard.finish().await;
                        return;
                    }
                    res = reader.read_blob() => match res {
                        Ok(Some(bytes)) => bytes,
                        _ => {
                            exec_guard.finish().await;
                            return;
                        }
                    }
                };
                Some(ImageInputBytes {
                    bytes,
                    mime_type: mask_mime.unwrap_or_else(|| "image/png".into()),
                })
            } else {
                None
            };
            let cancel_watcher = exec_cancel.clone();
            let reader_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        () = cancel_watcher.cancelled() => break,
                        frame = reader.read_frame::<ModelClientFrame>() => match frame {
                            Ok(Some(ModelClientFrame::Cancel)) | Ok(None) | Err(_) => {
                                cancel_watcher.cancel();
                                break;
                            }
                            Ok(Some(_)) => {}
                        }
                    }
                }
            });
            let result = owner
                .execute_local_image_generation(
                    &connection_id,
                    &model_id,
                    &format!("remote:{isolation_key}"),
                    &prompt,
                    reference_images,
                    mask,
                    aspect_ratio,
                    quality,
                    background,
                    &exec_cancel,
                )
                .await;
            match result {
                Ok((candidate, response)) => {
                    let meta = RemoteGeneratedImageResponse {
                        model: candidate.model_id,
                        display_name: candidate.display_name,
                        connection_name: candidate.connection_name,
                        text: response.text,
                        images: response
                            .images
                            .iter()
                            .map(|img| RemoteGeneratedImageMeta {
                                mime_type: img.mime_type.clone(),
                                width: img.width as u32,
                                height: img.height as u32,
                                revised_prompt: img.revised_prompt.clone(),
                            })
                            .collect(),
                    };
                    if write_frame_cancellable(
                        &mut writer,
                        &ModelServerFrame::GeneratedImages(Ok(meta)),
                        &exec_cancel,
                    )
                    .await
                    .is_ok()
                    {
                        for img in &response.images {
                            if write_blob_cancellable(&mut writer, &img.bytes, &exec_cancel)
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "Remote image generation failed");
                    let _ = tokio::time::timeout(
                        Duration::from_millis(200),
                        write_frame(
                            &mut writer,
                            &ModelServerFrame::GeneratedImages(Err(sanitize_remote_error_message(
                                &error,
                            ))),
                        ),
                    )
                    .await;
                }
            }
            exec_cancel.cancel();
            let _ = reader_task.await;
            exec_guard.finish().await;
        }
        ModelClientFrame::WatchCatalog => unreachable!(),
        ModelClientFrame::Cancel => {}
    }
}

fn remote_provider_tools(
    protocol: Option<ProviderToolProtocol>,
    supports_openai_compatible_responses: bool,
) -> Option<ProviderToolProtocol> {
    match protocol {
        Some(ProviderToolProtocol::OpenaiCompatibleResponses)
            if !supports_openai_compatible_responses =>
        {
            Some(ProviderToolProtocol::OpenaiResponses)
        }
        other => other,
    }
}

async fn prepare_local_for_remote(
    owner: &Arc<Owner>,
    connection_id: String,
    model_id: String,
    service_tier: Option<String>,
    thinking_level: Option<ThinkingLevel>,
    session_id: String,
    supports_openai_compatible_responses: bool,
) -> Result<RemotePreparedModel, String> {
    let selection = ModelSelection {
        host_root_id: None,
        service_tier: service_tier.clone(),
        connection_id: connection_id.clone(),
        model_id: model_id.clone(),
    };
    let source = crate::model::Source::select(
        owner.configuration.clone(),
        owner.catalog.clone(),
        owner.credentials_clone(),
        selection,
        thinking_level,
        session_id,
        owner.source_revision_clone(),
    )
    .await
    .map_err(|error| error.to_string())?;
    let prepared = source
        .capture_public_without_auth()
        .await
        .map_err(|error| error.to_string())?;
    let route_fingerprint =
        compute_route_fingerprint(&prepared.adapter, &prepared.protocol, &prepared.base_url);
    let provider = source.accepted.provider_identity();
    let public_model = source.accepted.public_model_clone();
    let model_override = source.accepted.model_override_clone();
    let provider_tools = remote_provider_tools(
        prepared.provider_tools,
        supports_openai_compatible_responses,
    );
    Ok(RemotePreparedModel {
        connection_id,
        connection_slug: source.accepted.binding.connection_slug,
        model: source.accepted.binding.model,
        service_tier: source.accepted.service_tier,
        provider_id: prepared.provider_id,
        provider,
        adapter: prepared.adapter,
        protocol: prepared.protocol,
        capabilities: prepared.capabilities,
        input_modalities: prepared.input_modalities,
        media_transport: prepared.media_transport,
        image_input: prepared.image_input,
        provider_tools,
        request_compression: prepared.request_compression,
        options: prepared.options,
        context: prepared.context,
        main_output_limit: prepared.main_output_limit,
        input_limit: source.accepted.input_limit,
        thinking_level: source.accepted.thinking_level,
        editing_tools: source.accepted.editing_tools,
        code_language: source.accepted.code_language,
        public_model,
        model_override,
        route_fingerprint,
        ephemeral_effort: prepared.ephemeral_effort,
        thinking_levels: prepared.thinking_levels,
    })
}

struct UnboundedBudget;
impl SourceBudget for UnboundedBudget {
    fn allocate(
        &self,
        bytes: usize,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = std::io::Result<ChargedBuffer>> + Send + '_>,
    > {
        Box::pin(async move { Ok(ChargedBuffer::new(vec![0u8; bytes], ())) })
    }
}

async fn read_source_bytes(bytes: &SourceBytes) -> Result<Vec<u8>, ModelError> {
    match bytes {
        SourceBytes::Inline(b) => Ok(b.to_vec()),
        SourceBytes::Source(src) => {
            let budget: Arc<dyn SourceBudget> = Arc::new(UnboundedBudget);
            let mut cursor = src.open(budget.clone());
            let mut out = Vec::new();
            loop {
                let buf = budget
                    .allocate(64 * 1024)
                    .await
                    .map_err(|e| ModelError::Adapter(e.to_string()))?;
                let read = cursor
                    .read_chunk(buf)
                    .await
                    .map_err(|e| ModelError::Adapter(e.to_string()))?;
                if read.bytes_read > 0 {
                    out.extend_from_slice(&read.buffer.as_ref()[..read.bytes_read]);
                }
                if read.eof {
                    break;
                }
            }
            Ok(out)
        }
    }
}

async fn read_text_source(source: &TextSource) -> Result<String, ModelError> {
    let raw = read_source_bytes(source.bytes()).await?;
    match source.encoding() {
        TextEncoding::Utf8 => {
            String::from_utf8(raw).map_err(|e| ModelError::Adapter(e.to_string()))
        }
        TextEncoding::JsonString => {
            serde_json::from_slice(&raw).map_err(|e| ModelError::Adapter(e.to_string()))
        }
    }
}

async fn read_json_source(source: &JsonSource) -> Result<Value, ModelError> {
    let raw = read_source_bytes(source.bytes()).await?;
    serde_json::from_slice(&raw).map_err(|e| ModelError::Adapter(e.to_string()))
}

async fn read_opt_json(source: &Option<JsonSource>) -> Result<Option<Value>, ModelError> {
    match source {
        Some(src) => read_json_source(src).await.map(Some),
        None => Ok(None),
    }
}

async fn read_content_recipes(
    source: &Arc<dyn RecipeSource<ContentRecipe>>,
    blobs: &mut Vec<Vec<u8>>,
) -> Result<Vec<ContentPart>, ModelError> {
    let mut cursor = source.open(0);
    let mut parts = Vec::with_capacity(source.len());
    while let Some(recipe) = cursor
        .next()
        .await
        .map_err(|e| ModelError::Adapter(e.to_string()))?
    {
        match recipe {
            ContentRecipe::Text {
                text,
                provider_options,
            } => {
                parts.push(ContentPart::Text {
                    text: read_text_source(&text).await?,
                    provider_options: read_opt_json(&provider_options).await?,
                });
            }
            ContentRecipe::Media {
                media,
                provider_options,
            } => {
                let raw = read_source_bytes(&media.bytes).await?;
                let media_type = read_text_source(&media.media_type).await?;
                let idx = blobs.len();
                blobs.push(raw);
                parts.push(ContentPart::File {
                    data: FileData::Data(format!("{BLOB_PREFIX}{idx}")),
                    media_type,
                    provider_options: read_opt_json(&provider_options).await?,
                });
            }
        }
    }
    Ok(parts)
}

async fn read_tool_output_recipe(
    recipe: &ToolOutputRecipe,
    blobs: &mut Vec<Vec<u8>>,
) -> Result<ToolOutput, ModelError> {
    Ok(match recipe {
        ToolOutputRecipe::Text(t) => ToolOutput::Text(read_text_source(t).await?),
        ToolOutputRecipe::ErrorText(t) => ToolOutput::ErrorText(read_text_source(t).await?),
        ToolOutputRecipe::Json(j) => ToolOutput::Json(read_json_source(j).await?),
        ToolOutputRecipe::ErrorJson(j) => ToolOutput::ErrorJson(read_json_source(j).await?),
        ToolOutputRecipe::Content(c) => ToolOutput::Content(read_content_recipes(c, blobs).await?),
    })
}

async fn read_tool_result_recipe(
    recipe: &ToolResultRecipe,
    blobs: &mut Vec<Vec<u8>>,
) -> Result<maka_agent_facts::model::prompt::ToolResult, ModelError> {
    let id = read_text_source(&recipe.tool_call_id).await?;
    let name = read_text_source(&recipe.tool_name).await?;
    let output = read_tool_output_recipe(&recipe.output, blobs).await?;
    let provider_options = read_opt_json(&recipe.provider_options).await?;
    let msg = Message::tool(id, name, output);
    let Message::Tool { mut content, .. } = msg else {
        unreachable!();
    };
    let mut result = content.pop().unwrap();
    result.provider_options = provider_options;
    Ok(result)
}

async fn extract_message_blobs(
    msg: &mut Message,
    blobs: &mut Vec<Vec<u8>>,
) -> Result<(), ModelError> {
    match msg {
        Message::User { content, .. } => {
            for part in content {
                extract_content_part_blobs(part, blobs).await?;
            }
        }
        Message::Tool { content, .. } => {
            for result in content {
                if let ToolOutput::Content(parts) = &mut result.output {
                    for part in parts {
                        extract_content_part_blobs(part, blobs).await?;
                    }
                }
            }
        }
        Message::Assistant { content, .. } => {
            for part in content {
                if let AssistantPart::ToolResult {
                    output: ToolOutput::Content(parts),
                    ..
                } = part
                {
                    for part in parts {
                        extract_content_part_blobs(part, blobs).await?;
                    }
                }
            }
        }
        Message::System { .. } => {}
    }
    Ok(())
}

async fn extract_content_part_blobs(
    part: &mut ContentPart,
    blobs: &mut Vec<Vec<u8>>,
) -> Result<(), ModelError> {
    if let ContentPart::File { data, .. } = part
        && let FileData::Source(source) = data
    {
        let raw = source
            .read_all_bytes()
            .await
            .map_err(|e| ModelError::Adapter(e.to_string()))?;
        let idx = blobs.len();
        blobs.push(raw);
        *data = FileData::Data(format!("{BLOB_PREFIX}{idx}"));
    }
    Ok(())
}

fn hydrate_content_part_blobs(part: &mut ContentPart, blobs: &[Vec<u8>]) {
    if let ContentPart::File {
        data: FileData::Data(text),
        ..
    } = part
        && let Some(idx_str) = text.strip_prefix(BLOB_PREFIX)
        && let Ok(idx) = idx_str.parse::<usize>()
        && let Some(raw) = blobs.get(idx)
    {
        *text = BASE64.encode(raw);
    }
}

fn hydrate_message_blobs(messages: &mut [Message], blobs: &[Vec<u8>]) {
    if blobs.is_empty() {
        return;
    }
    for msg in messages {
        match msg {
            Message::User { content, .. } => {
                for part in content {
                    hydrate_content_part_blobs(part, blobs);
                }
            }
            Message::Tool { content, .. } => {
                for result in content {
                    if let ToolOutput::Content(parts) = &mut result.output {
                        for part in parts {
                            hydrate_content_part_blobs(part, blobs);
                        }
                    }
                }
            }
            Message::Assistant { content, .. } => {
                for part in content {
                    if let AssistantPart::ToolResult {
                        output: ToolOutput::Content(parts),
                        ..
                    } = part
                    {
                        for part in parts {
                            hydrate_content_part_blobs(part, blobs);
                        }
                    }
                }
            }
            Message::System { .. } => {}
        }
    }
}

async fn materialize_prompt_messages(
    prompt: &Prompt,
) -> Result<(Vec<Message>, Vec<Vec<u8>>), ModelError> {
    let mut blobs = Vec::new();
    if let Some(recipes) = prompt.recipes() {
        let mut cursor = recipes.open(0);
        let mut messages = Vec::with_capacity(recipes.len());
        while let Some(recipe) = cursor
            .next()
            .await
            .map_err(|e| ModelError::Adapter(e.to_string()))?
        {
            let msg = match recipe {
                MessageRecipe::System {
                    content,
                    provider_options,
                } => Message::System {
                    content: read_text_source(&content).await?,
                    provider_options: read_opt_json(&provider_options).await?,
                },
                MessageRecipe::User {
                    content,
                    provider_options,
                    ..
                } => Message::User {
                    content: read_content_recipes(&content, &mut blobs).await?,
                    provider_options: read_opt_json(&provider_options).await?,
                },
                MessageRecipe::Assistant {
                    content,
                    provider_options,
                } => {
                    let mut pcursor = content.open(0);
                    let mut parts = Vec::with_capacity(content.len());
                    while let Some(part) = pcursor
                        .next()
                        .await
                        .map_err(|e| ModelError::Adapter(e.to_string()))?
                    {
                        let converted = match part {
                            AssistantRecipe::CodexCompaction { item } => {
                                AssistantPart::CodexCompaction {
                                    item: read_json_source(&item).await?,
                                }
                            }
                            AssistantRecipe::Text {
                                text,
                                provider_options,
                            } => AssistantPart::Text {
                                text: read_text_source(&text).await?,
                                provider_options: read_opt_json(&provider_options).await?,
                            },
                            AssistantRecipe::Reasoning {
                                text,
                                provider_options,
                            } => AssistantPart::Reasoning {
                                text: read_text_source(&text).await?,
                                provider_options: read_opt_json(&provider_options).await?,
                            },
                            AssistantRecipe::ToolCall {
                                tool_call_id,
                                tool_name,
                                input,
                                provider_executed,
                                provider_options,
                                ..
                            } => {
                                let input = match input {
                                    ToolInputRecipe::Text(raw) => ToolInput::InvalidJson {
                                        raw: read_text_source(&raw).await?,
                                    },
                                    ToolInputRecipe::Json(val) => {
                                        ToolInput::Json(read_json_source(&val).await?)
                                    }
                                };
                                AssistantPart::ToolCall {
                                    tool_call_id: read_text_source(&tool_call_id).await?,
                                    tool_name: read_text_source(&tool_name).await?,
                                    input,
                                    provider_executed,
                                    provider_options: read_opt_json(&provider_options).await?,
                                }
                            }
                            AssistantRecipe::ToolResult(result) => AssistantPart::ToolResult {
                                tool_call_id: read_text_source(&result.tool_call_id).await?,
                                tool_name: read_text_source(&result.tool_name).await?,
                                output: read_tool_output_recipe(&result.output, &mut blobs).await?,
                                provider_options: read_opt_json(&result.provider_options).await?,
                            },
                        };
                        parts.push(converted);
                    }
                    Message::Assistant {
                        content: parts,
                        provider_options: read_opt_json(&provider_options).await?,
                    }
                }
                MessageRecipe::Tool {
                    content,
                    provider_options,
                } => {
                    let mut rcursor = content.open(0);
                    let mut results = Vec::with_capacity(content.len());
                    while let Some(result) = rcursor
                        .next()
                        .await
                        .map_err(|e| ModelError::Adapter(e.to_string()))?
                    {
                        results.push(read_tool_result_recipe(&result, &mut blobs).await?);
                    }
                    Message::Tool {
                        content: results,
                        provider_options: read_opt_json(&provider_options).await?,
                    }
                }
            };
            messages.push(msg);
        }
        return Ok((messages, blobs));
    }
    let mut cursor = prompt.open();
    let mut messages = Vec::new();
    while let Some(mut msg) = cursor.next().await? {
        extract_message_blobs(&mut msg, &mut blobs).await?;
        messages.push(msg);
    }
    Ok((messages, blobs))
}

#[cfg(test)]
mod tests {
    use super::provider_session;
    use super::*;
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai, reply};
    use maka_agent_facts::{
        configuration::{CatalogMutationResult, InputModalities, ModelCapabilities},
        model::request::ProviderKind,
        provider::Credential,
    };
    use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};
    use maka_host_runtime::application::{Attachments, RootCallError};
    use maka_model::{ProviderAuth, ProviderConfig, RemoteProviderRoute};
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn provider_session_separates_conversations_of_one_peer() {
        let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        assert_eq!(
            provider_session("root", Some(a)),
            provider_session("root", Some(a))
        );
        assert_ne!(
            provider_session("root", Some(a)),
            provider_session("root", Some(b))
        );
        assert_eq!(provider_session("root", None), "remote:root");
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum LegacyProviderToolProtocol {
        OpenaiResponses,
        DeepseekResponses,
        AnthropicMessages,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacyRemotePreparedModel {
        provider_tools: Option<LegacyProviderToolProtocol>,
        protocol: ProviderKind,
    }

    #[derive(Debug, Deserialize)]
    #[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
    enum LegacyModelServerFrame {
        PreparedModel(Result<Box<LegacyRemotePreparedModel>, String>),
    }

    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
    enum LegacyModelClientFrame {
        PrepareModel {
            connection_id: String,
            model_id: String,
            service_tier: Option<String>,
            thinking_level: Option<ThinkingLevel>,
            session_id: String,
        },
    }

    struct DuplexModelRouter {
        owner: Arc<Owner>,
    }

    impl RootRouter for DuplexModelRouter {
        fn call<'a>(
            &'a self,
            _root: &'a str,
            _endpoint: &'a str,
            _method: &'a str,
            _input: Value,
            _attachments: Attachments,
            _mutation: Option<Uuid>,
        ) -> BoxFuture<'a, Result<Value, RootCallError>> {
            Box::pin(async { Ok(Value::Null) })
        }

        fn open_stream<'a>(
            &'a self,
            _root: &'a str,
            channel: &'a str,
        ) -> BoxFuture<'a, Result<RootStream, RootCallError>> {
            let owner = self.owner.clone();
            let channel = channel.to_owned();
            Box::pin(async move {
                if channel != MODEL_CHANNEL {
                    return Err(RootCallError::Unavailable(format!(
                        "unexpected channel: {channel}"
                    )));
                }
                let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
                let peer = RootStreamPeer::Server {
                    root_id: "peer-test".into(),
                    co_located: true,
                };
                tokio::spawn(async move {
                    handle_model_stream(
                        owner,
                        peer,
                        Box::new(server_stream),
                        CancellationToken::new(),
                    )
                    .await;
                });
                Ok(Box::new(client_stream) as RootStream)
            })
        }
    }

    async fn add_api_key_connection(
        config: &Arc<maka_config::ConfigurationStore>,
        provider_name: &str,
        slug: &str,
        base_url: &str,
        model_id: &str,
        model_override: Value,
    ) -> String {
        let expected_catalog_revision = config.catalog().await.expect("catalog").revision;
        let provider = json!({
            "packageId": maka_providers::api::ID,
            "entryId": maka_providers::api::ID,
            "scope": "profile",
            "name": provider_name,
        });
        let CatalogMutationResult::Committed {
            connection: Some(connection),
            ..
        } = config
            .create_connection(
                serde_json::from_value(json!({
                    "expectedCatalogRevision": expected_catalog_revision,
                    "connection": {
                        "slug": slug,
                        "name": slug,
                        "provider": provider,
                        "configuration": { "baseUrl": base_url },
                        "enabled": true,
                        "enabledModelIds": [model_id],
                        "modelOverrides": {
                            model_id: model_override
                        }
                    }
                }))
                .expect("create connection input"),
            )
            .await
            .expect("create connection")
        else {
            panic!("expected committed connection for {slug}");
        };
        let LoginPreparation::Ready(login) = config
            .prepare_oauth_login(
                serde_json::from_value(json!({
                    "expectedCredential": null,
                    "attemptId": Uuid::new_v4(),
                    "target": {
                        "kind": "existing",
                        "expected": {
                            "connectionId": connection.connection_id,
                            "revision": connection.revision,
                            "provider": provider,
                            "slug": slug,
                            "configuration": { "baseUrl": base_url }
                        },
                        "configuration": { "baseUrl": base_url }
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": { "apiKey": "test-api-key" }
                    }
                }))
                .expect("login input"),
            )
            .await
            .expect("prepare credential")
        else {
            panic!("expected ready login for {slug}");
        };
        assert!(login.claim().await.expect("claim login"));
        assert!(matches!(
            login
                .complete(
                    Credential {
                        secret: "test-api-key".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .expect("complete login"),
            LoginCompletion::Committed(_)
        ));
        connection.connection_id
    }

    #[test]
    fn remote_provider_tools_downgrades_only_openai_compatible_responses_when_unsupported() {
        assert_eq!(
            remote_provider_tools(Some(ProviderToolProtocol::OpenaiCompatibleResponses), false),
            Some(ProviderToolProtocol::OpenaiResponses)
        );
        assert_eq!(
            remote_provider_tools(Some(ProviderToolProtocol::OpenaiCompatibleResponses), true),
            Some(ProviderToolProtocol::OpenaiCompatibleResponses)
        );
        for protocol in [
            Some(ProviderToolProtocol::OpenaiResponses),
            Some(ProviderToolProtocol::DeepseekResponses),
            Some(ProviderToolProtocol::AnthropicMessages),
            None,
        ] {
            assert_eq!(remote_provider_tools(protocol, false), protocol);
            assert_eq!(remote_provider_tools(protocol, true), protocol);
        }
    }

    #[test]
    fn prepare_model_wire_frame_is_forward_and_backward_compatible() {
        let legacy_json = json!({
            "kind": "prepare_model",
            "payload": {
                "connection_id": "conn-1",
                "model_id": "grok-4.5",
                "service_tier": null,
                "thinking_level": null,
                "session_id": "sess-1"
            }
        });
        let decoded: ModelClientFrame =
            serde_json::from_value(legacy_json).expect("decode legacy PrepareModel");
        match decoded {
            ModelClientFrame::PrepareModel {
                connection_id,
                model_id,
                supports_openai_compatible_responses,
                ..
            } => {
                assert_eq!(connection_id, "conn-1");
                assert_eq!(model_id, "grok-4.5");
                assert!(!supports_openai_compatible_responses);
            }
            _ => panic!("expected PrepareModel"),
        }

        let modern = ModelClientFrame::PrepareModel {
            connection_id: "conn-1".into(),
            model_id: "grok-4.5".into(),
            service_tier: None,
            thinking_level: None,
            session_id: "sess-1".into(),
            supports_openai_compatible_responses: true,
        };
        let wire_bytes = serde_json::to_vec(&modern).expect("serialize modern PrepareModel");
        let legacy_decoded: LegacyModelClientFrame = serde_json::from_slice(&wire_bytes)
            .expect("legacy peer should ignore supports_openai_compatible_responses");
        assert_eq!(
            legacy_decoded,
            LegacyModelClientFrame::PrepareModel {
                connection_id: "conn-1".into(),
                model_id: "grok-4.5".into(),
                service_tier: None,
                thinking_level: None,
                session_id: "sess-1".into(),
            }
        );
    }

    #[test]
    fn new_peer_decodes_older_host_openai_responses_wire_value() {
        let sample = RemotePreparedModel {
            connection_id: "conn-xai".into(),
            connection_slug: "xai".into(),
            model: "grok-4.5".into(),
            service_tier: None,
            provider_id: "xai".into(),
            provider: serde_json::from_value(json!({
                "packageId": maka_providers::api::ID,
                "entryId": maka_providers::api::ID,
                "scope": "profile",
                "name": "xai",
            }))
            .expect("provider identity"),
            adapter: "responses".into(),
            protocol: ProviderKind::OpenaiResponses,
            capabilities: ModelCapabilities::default(),
            input_modalities: InputModalities::default(),
            media_transport: Default::default(),
            image_input: None,
            provider_tools: Some(ProviderToolProtocol::OpenaiResponses),
            request_compression: Default::default(),
            options: json!({}),
            context: None,
            main_output_limit: None,
            input_limit: None,
            thinking_level: None,
            editing_tools: None,
            code_language: Default::default(),
            public_model: None,
            model_override: None,
            route_fingerprint: "fp".into(),
            ephemeral_effort: false,
            thinking_levels: vec![],
        };
        let frame_json =
            serde_json::to_value(ModelServerFrame::PreparedModel(Ok(Box::new(sample))))
                .expect("serialize PreparedModel");
        assert_eq!(
            frame_json["payload"]["Ok"]["providerTools"],
            json!("openai_responses")
        );
        let decoded: ModelServerFrame =
            serde_json::from_value(frame_json).expect("modern peer decodes older host frame");
        match decoded {
            ModelServerFrame::PreparedModel(Ok(prepared)) => {
                assert_eq!(
                    prepared.provider_tools,
                    Some(ProviderToolProtocol::OpenaiResponses)
                );
            }
            _ => panic!("expected PreparedModel(Ok(..))"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_model_preparation_negotiates_provider_tools_across_old_and_new_peers() {
        let fx = Boundary::open(
            mock_ai(Arc::new(Script::default()), |_, _, _| async { reply("ok") }).await,
            false,
        )
        .await;

        let openai_conn = add_api_key_connection(
            &fx.config,
            "openai",
            "openai-canonical",
            "https://api.openai.com/v1",
            "gpt-5.4",
            json!({
                "capabilities": { "webSearch": true }
            }),
        )
        .await;
        let xai_conn = add_api_key_connection(
            &fx.config,
            "xai",
            "xai-responses",
            "https://api.x.ai/v1",
            "grok-4.5",
            json!({
                "apiProtocol": "openai-responses",
                "capabilities": { "webSearch": true }
            }),
        )
        .await;

        // 1. Old peer (omits supports_openai_compatible_responses) + new Host preparing non-OpenAI
        //    Responses endpoint -> Host downgrades wire value to "openai_responses" so the legacy
        //    3-variant enum decodes cleanly with no unknown-variant error.
        let (mut legacy_client, server_stream) = tokio::io::duplex(64 * 1024);
        let owner_for_legacy = fx.owner.clone();
        let peer = RootStreamPeer::Server {
            root_id: "legacy-peer".into(),
            co_located: true,
        };
        let server_task = tokio::spawn(async move {
            handle_model_stream(
                owner_for_legacy,
                peer,
                Box::new(server_stream),
                CancellationToken::new(),
            )
            .await;
        });
        let legacy_request = LegacyModelClientFrame::PrepareModel {
            connection_id: xai_conn.clone(),
            model_id: "grok-4.5".into(),
            service_tier: None,
            thinking_level: None,
            session_id: "sess-legacy".into(),
        };
        write_frame(&mut legacy_client, &legacy_request)
            .await
            .expect("send legacy PrepareModel");
        let mut legacy_reader = FrameReader::new(legacy_client);
        let raw_response = legacy_reader
            .read_blob()
            .await
            .expect("read raw PreparedModel")
            .expect("non-eof PreparedModel");
        let wire_value: Value =
            serde_json::from_slice(&raw_response).expect("parse wire PreparedModel JSON");
        assert_eq!(
            wire_value["payload"]["Ok"]["providerTools"],
            json!("openai_responses")
        );
        let legacy_frame: LegacyModelServerFrame = serde_json::from_slice(&raw_response).expect(
            "legacy 3-variant peer should decode PreparedModel without unknown-variant error",
        );
        match legacy_frame {
            LegacyModelServerFrame::PreparedModel(Ok(prepared)) => {
                assert_eq!(prepared.protocol, ProviderKind::OpenaiResponses);
                assert_eq!(
                    prepared.provider_tools,
                    Some(LegacyProviderToolProtocol::OpenaiResponses)
                );
            }
            LegacyModelServerFrame::PreparedModel(Err(err)) => {
                panic!("unexpected PrepareModel error: {err}")
            }
        }
        server_task.await.expect("legacy server task");

        // 2. New peer + new Host via prepare_remote_model over RootRouter + duplex.
        let router: Arc<dyn RootRouter> = Arc::new(DuplexModelRouter {
            owner: fx.owner.clone(),
        });
        let canonical_prepared = prepare_remote_model(
            &router,
            "host-root",
            &openai_conn,
            "gpt-5.4",
            None,
            None,
            "sess-openai",
        )
        .await
        .expect("prepare canonical OpenAI remote model");
        assert_eq!(canonical_prepared.protocol, ProviderKind::OpenaiResponses);
        assert_eq!(
            canonical_prepared.provider_tools,
            Some(ProviderToolProtocol::OpenaiResponses)
        );

        let compat_prepared = prepare_remote_model(
            &router,
            "host-root",
            &xai_conn,
            "grok-4.5",
            None,
            None,
            "sess-xai",
        )
        .await
        .expect("prepare xAI Responses remote model");
        assert_eq!(compat_prepared.protocol, ProviderKind::OpenaiResponses);
        assert_eq!(
            compat_prepared.provider_tools,
            Some(ProviderToolProtocol::OpenaiCompatibleResponses)
        );

        // 3. Remote ProviderConfig::tool_context() -> maka_web::search::select round-trip.
        let web_capture = maka_web_api::contract::Capture {
            available: true,
            source: maka_web_api::settings::Source::Model,
            custom_available: false,
            basis: maka_web_api::contract::Basis {
                revision: None,
                credential_revision: None,
            },
        };
        let remote_provider_config = |prepared: &RemotePreparedModel| ProviderConfig {
            remote: Some(RemoteProviderRoute {
                host_root_id: "host-root".into(),
                connection_id: prepared.connection_id.clone(),
                service_tier: prepared.service_tier.clone(),
                provider_tools: prepared.provider_tools,
                route_fingerprint: Some(prepared.route_fingerprint.clone()),
            }),
            adapter: Some(prepared.adapter.clone()),
            connection_id: Some(prepared.connection_id.clone()),
            capabilities: prepared.capabilities,
            input_modalities: prepared.input_modalities,
            media_transport: prepared.media_transport,
            image_input: prepared.image_input.clone(),
            network: maka_network::Policy::default(),
            kind: prepared.protocol.clone(),
            model: prepared.model.clone(),
            base_url: String::new(),
            auth: ProviderAuth::ApiKey(String::new()),
            headers: std::collections::BTreeMap::new(),
            body_overlay: None,
            request_compression: prepared.request_compression,
        };

        let canonical_ctx = remote_provider_config(&canonical_prepared).tool_context();
        match maka_web::search::select(&web_capture, Some(&canonical_ctx)) {
            Some(maka_web::search::Selection::Provider(tool)) => {
                assert_eq!(tool.id, "openai.web_search");
                assert_eq!(tool.args, json!({ "searchContextSize": "medium" }));
            }
            _ => panic!("expected native openai.web_search for canonical OpenAI"),
        }

        let compat_ctx = remote_provider_config(&compat_prepared).tool_context();
        match maka_web::search::select(&web_capture, Some(&compat_ctx)) {
            Some(maka_web::search::Selection::Provider(tool)) => {
                assert_eq!(tool.id, "openai.web_search");
                assert_eq!(tool.args, json!({}));
            }
            _ => panic!("expected native openai.web_search for non-OpenAI Responses"),
        }

        let _ = fx.owner.close().await;
        drop(fx);
    }
}
