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

use crate::CellDiagnostic;
use maka_agent_facts::{attachment::StorageRef, tool_output::ImageOutput, tools::ToolError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;

/// Canonical SessionData reader; each Cell owns a separate unpublished draft.
#[derive(Clone)]
pub struct CellStore(maka_session_state::Session);

impl CellStore {
    pub fn new(session: maka_session_state::Session) -> Self {
        Self(session)
    }

    pub fn temporary() -> Result<Self, CellDiagnostic> {
        Ok(Self(
            maka_session_state::Backend::temporary()
                .map_err(state_error)?
                .session("scratch"),
        ))
    }
}

fn state_error(error: maka_session_state::Error) -> CellDiagnostic {
    CellDiagnostic::new(crate::CellDiagnosticKind::ExecutionError, error.to_string())
}

/// Synchronous notification admission shared by all cells of a Run. Closing
/// and enqueueing use the same lock; publication remains the Host's job.
#[derive(Clone, Default)]
pub struct NotificationGate(Arc<Mutex<bool>>);

impl NotificationGate {
    pub fn close(&self) {
        *self.0.lock().unwrap() = true;
    }

    pub fn close_if_empty<'a>(&self, mut contexts: impl Iterator<Item = &'a CellContext>) -> bool {
        let mut closed = self.0.lock().unwrap();
        if contexts.any(CellContext::has_notifications) {
            return false;
        }
        *closed = true;
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AuthorizedImageKey {
    session_id: String,
    relative_path: String,
    mime_type: String,
    kind: u8,
}

fn kind_tag(kind: maka_agent_facts::artifact::ArtifactKind) -> u8 {
    match kind {
        maka_agent_facts::artifact::ArtifactKind::Image => 1,
        maka_agent_facts::artifact::ArtifactKind::Audio => 2,
        maka_agent_facts::artifact::ArtifactKind::Video => 3,
        _ => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageAuthorizationError {
    Rejected(String),
    Unavailable(String),
}

/// Canonical Run/session verifier consulted on cache miss; must only run on
/// dedicated interpreter or blocking threads.
pub trait ImageAuthorizer: Send + Sync {
    fn verify(&self, image: &ImageOutput) -> Result<(), ImageAuthorizationError>;

    fn verify_media(
        &self,
        image: &ImageOutput,
        expected_kind: maka_agent_facts::artifact::ArtifactKind,
    ) -> Result<(), ImageAuthorizationError> {
        if maka_agent_facts::artifact::ArtifactKind::from_mime(&image.mime_type) != expected_kind {
            return Err(ImageAuthorizationError::Rejected(format!(
                "Cell media MIME {} does not match requested output kind",
                image.mime_type
            )));
        }
        self.verify(image)
    }
}

#[derive(Clone, Default)]
pub struct AuthorizedImages {
    cache: Arc<Mutex<BTreeSet<AuthorizedImageKey>>>,
    verifier: Option<Arc<dyn ImageAuthorizer>>,
}

impl AuthorizedImages {
    pub fn with_verifier(verifier: Arc<dyn ImageAuthorizer>) -> Self {
        Self {
            cache: Arc::default(),
            verifier: Some(verifier),
        }
    }

    pub fn authorize(&self, image: &ImageOutput) {
        self.authorize_media(
            &image.reference,
            &image.mime_type,
            maka_agent_facts::artifact::ArtifactKind::Image,
        );
    }

    pub fn authorize_media(
        &self,
        reference: &StorageRef,
        mime_type: &str,
        kind: maka_agent_facts::artifact::ArtifactKind,
    ) {
        if let StorageRef::SessionFile {
            session_id,
            relative_path,
        } = reference
        {
            self.cache.lock().unwrap().insert(AuthorizedImageKey {
                session_id: session_id.clone(),
                relative_path: relative_path.clone(),
                mime_type: maka_agent_facts::attachment::normalize_media_mime(mime_type),
                kind: kind_tag(kind),
            });
        }
    }

    pub fn contains(&self, image: &ImageOutput) -> bool {
        self.contains_media(
            &image.reference,
            &image.mime_type,
            maka_agent_facts::artifact::ArtifactKind::Image,
        )
    }

    pub fn contains_media(
        &self,
        reference: &StorageRef,
        mime_type: &str,
        kind: maka_agent_facts::artifact::ArtifactKind,
    ) -> bool {
        let StorageRef::SessionFile {
            session_id,
            relative_path,
        } = reference
        else {
            return false;
        };
        self.cache.lock().unwrap().contains(&AuthorizedImageKey {
            session_id: session_id.clone(),
            relative_path: relative_path.clone(),
            mime_type: maka_agent_facts::attachment::normalize_media_mime(mime_type),
            kind: kind_tag(kind),
        })
    }

    pub fn verify(&self, image: &ImageOutput) -> Result<(), ImageAuthorizationError> {
        self.verify_media(
            &image.reference,
            &image.mime_type,
            maka_agent_facts::artifact::ArtifactKind::Image,
            "image",
        )
    }

    pub fn verify_media(
        &self,
        reference: &StorageRef,
        mime_type: &str,
        expected_kind: maka_agent_facts::artifact::ArtifactKind,
        kind_label: &str,
    ) -> Result<(), ImageAuthorizationError> {
        if self.contains_media(reference, mime_type, expected_kind) {
            return Ok(());
        }
        let Some(verifier) = &self.verifier else {
            return Err(ImageAuthorizationError::Rejected(format!(
                "{kind_label}() ref must be a Host {kind_label} returned by a tool in this session"
            )));
        };
        let probe = ImageOutput {
            mime_type: mime_type.to_owned(),
            reference: reference.clone(),
            detail: None,
        };
        verifier.verify_media(&probe, expected_kind)?;
        self.authorize_media(reference, mime_type, expected_kind);
        Ok(())
    }
}

pub use maka_agent_facts::cells::CellOutput;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ToolMetadata {
    pub name: String,
    pub description: String,
}

/// Maximum cumulative bytes a Cell may emit into Host memory across its entire lifetime.
/// Independent of model display budgets and never reset across yields, because Host re-merges
/// yielded outputs into the completed observation.
pub const MAX_CELL_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

/// A cell's JSON scratch data and emitted output, separate from its interpreter heap.
/// Host observers own delivery; the VM only appends and requests an observation.
#[derive(Clone)]
pub struct CellContext(Arc<Inner>);

struct Inner {
    draft: maka_session_state::Draft,
    state: Mutex<State>,
    changed: Notify,
    notification_ready: Notify,
    metadata: Vec<ToolMetadata>,
    notification_gate: NotificationGate,
    authorized_images: AuthorizedImages,
    timeout: crate::timeout::TimeoutClock,
}

struct State {
    output: Vec<CellOutput>,
    notifications: VecDeque<String>,
    emitted_bytes: usize,
    max_output_bytes: usize,
    deduplicate_images: bool,
    yielded: bool,
    failure: Option<ToolError>,
}

impl CellContext {
    pub fn new(store: CellStore, metadata: Vec<ToolMetadata>) -> Result<Self, CellDiagnostic> {
        Self::with_notification_gate(store, metadata, NotificationGate::default())
    }

    pub fn with_notification_gate(
        store: CellStore,
        metadata: Vec<ToolMetadata>,
        notification_gate: NotificationGate,
    ) -> Result<Self, CellDiagnostic> {
        Self::with_controls(
            store,
            metadata,
            notification_gate,
            AuthorizedImages::default(),
        )
    }

    pub fn with_authorized_images(
        store: CellStore,
        metadata: Vec<ToolMetadata>,
        authorized_images: AuthorizedImages,
    ) -> Result<Self, CellDiagnostic> {
        Self::with_controls(
            store,
            metadata,
            NotificationGate::default(),
            authorized_images,
        )
    }

    fn with_controls(
        store: CellStore,
        metadata: Vec<ToolMetadata>,
        notification_gate: NotificationGate,
        authorized_images: AuthorizedImages,
    ) -> Result<Self, CellDiagnostic> {
        let draft = store.0.draft();
        Ok(Self(Arc::new(Inner {
            draft,
            state: Mutex::new(State {
                output: Vec::new(),
                notifications: VecDeque::new(),
                emitted_bytes: 0,
                max_output_bytes: MAX_CELL_OUTPUT_BYTES,
                deduplicate_images: false,
                yielded: false,
                failure: None,
            }),
            changed: Notify::new(),
            notification_ready: Notify::new(),
            metadata,
            notification_gate,
            authorized_images,
            timeout: Default::default(),
        })))
    }

    pub fn authorize_image(&self, image: &ImageOutput) {
        self.0.authorized_images.authorize(image);
    }

    pub fn authorize_media(
        &self,
        reference: &StorageRef,
        mime_type: &str,
        kind: maka_agent_facts::artifact::ArtifactKind,
    ) {
        self.0
            .authorized_images
            .authorize_media(reference, mime_type, kind);
    }

    pub fn metadata(&self) -> &[ToolMetadata] {
        &self.0.metadata
    }

    /// Exclude a trusted Host wait from the REPL timeout. JavaScript cannot
    /// acquire this scope; execution continues to consume budget while it lives.
    pub fn suspend_timeout(&self) -> crate::CellTimeoutGuard {
        self.0.timeout.suspend()
    }

    /// Interpreter-only scope around each synchronous VM dispatch or poll.
    pub fn enter_execution(&self) -> crate::CellTimeoutGuard {
        self.0.timeout.execute()
    }

    /// Start an interpreter watchdog now, excluding only suspended Host waits.
    /// This does not suspend cancellation or heap accounting.
    pub fn timeout_budget(&self, budget: std::time::Duration) -> crate::CellTimeoutBudget {
        self.0.timeout.budget(budget)
    }

    /// Observation tools can emit a screenshot automatically and then receive
    /// the same image through explicit output. Count it once in this batch;
    /// retain no image cache across evaluations or drained batches.
    pub fn with_image_deduplication(self) -> Self {
        self.0.state.lock().unwrap().deduplicate_images = true;
        self
    }

    /// Host failures are visible before drain, but never erased by user exception handling.
    pub fn failure(&self) -> Option<ToolError> {
        self.0.state.lock().unwrap().failure.clone()
    }

    pub fn fail(&self, error: ToolError) {
        let mut state = self.0.state.lock().unwrap();
        let replace = match &state.failure {
            None => true,
            Some(ToolError::OutcomeUnknown(_) | ToolError::OperationUnknown { .. }) => !matches!(
                error,
                ToolError::OutcomeUnknown(_) | ToolError::OperationUnknown { .. }
            ),
            Some(_) => false,
        };
        if replace {
            state.failure = Some(error);
        }
        drop(state);
        self.yield_output();
    }

    pub fn load(&self, key: &str) -> Result<Option<Value>, CellDiagnostic> {
        self.0
            .draft
            .load(key)
            .map_err(|error| self.state_failure(error))
    }

    pub fn store(&self, key: String, value: Value) -> Result<(), CellDiagnostic> {
        self.0
            .draft
            .store(&key, &value)
            .map_err(|error| self.state_failure(error))
    }

    fn state_failure(&self, error: maka_session_state::Error) -> CellDiagnostic {
        // Storage failure remains fatal even if user code catches the helper error.
        self.fail(ToolError::Persistence(error.to_string()));
        state_error(error)
    }

    /// Seal and transfer this Cell's private changes. The caller must first
    /// settle all effects and verify success, then publish these changes with
    /// Run acceptance and Cell completion in one canonical Root transaction.
    /// Taking the draft alone never publishes anything.
    pub fn take_draft(&self) -> Result<maka_session_state::SessionDraft, CellDiagnostic> {
        if let Some(error) = self.failure() {
            return Err(CellDiagnostic::new(
                crate::CellDiagnosticKind::ToolFailure,
                error.to_string(),
            ));
        }
        self.0
            .draft
            .freeze()
            .map_err(|error| self.state_failure(error))
    }

    /// Explicit Cell-local discovery staging, separate from Session staging.
    pub fn stage_loaded(
        &self,
        names: std::collections::BTreeSet<String>,
    ) -> Result<(), CellDiagnostic> {
        self.0
            .draft
            .stage_loaded(names)
            .map_err(|error| self.state_failure(error))
    }

    pub fn emit(&self, mut output: CellOutput) -> Result<(), CellDiagnostic> {
        let verification = match &output {
            CellOutput::Image { image } => Some(self.0.authorized_images.verify(image)),
            CellOutput::Audio { audio } => Some(self.0.authorized_images.verify_media(
                &audio.reference,
                &audio.mime_type,
                maka_agent_facts::artifact::ArtifactKind::Audio,
                "audio",
            )),
            CellOutput::Video { video } => Some(self.0.authorized_images.verify_media(
                &video.reference,
                &video.mime_type,
                maka_agent_facts::artifact::ArtifactKind::Video,
                "video",
            )),
            CellOutput::Text { .. } | CellOutput::Media { .. } => None,
        };
        if let Some(Err(error)) = verification {
            return Err(match error {
                ImageAuthorizationError::Rejected(message) => {
                    CellDiagnostic::new(crate::CellDiagnosticKind::ExecutionError, message)
                }
                ImageAuthorizationError::Unavailable(message) => {
                    self.fail(ToolError::Persistence(message.clone()));
                    CellDiagnostic::new(crate::CellDiagnosticKind::ExecutionError, message)
                }
            });
        }
        if let CellOutput::Media { content, .. } = &mut output {
            let validated = match content {
                maka_agent_facts::capability::ContentBlock::Image { data, mime_type } => {
                    maka_agent_facts::tool_output::validate_image_base64(data, mime_type)
                        .map(|(normalized, _)| *mime_type = normalized)
                }
                maka_agent_facts::capability::ContentBlock::Audio { data, mime_type } => {
                    maka_agent_facts::tool_output::validate_audio_base64(data, mime_type)
                        .map(|(normalized, _)| *mime_type = normalized)
                }
                maka_agent_facts::capability::ContentBlock::Resource {
                    mime_type: Some(mime_type),
                    blob: Some(data),
                    ..
                } if maka_agent_facts::attachment::normalize_media_mime(mime_type)
                    .starts_with("video/") =>
                {
                    maka_agent_facts::tool_output::validate_video_base64(data, mime_type)
                        .map(|(normalized, _)| *mime_type = normalized)
                }
                _ => Err("expected image, audio, or video content"),
            };
            if let Err(message) = validated {
                return Err(CellDiagnostic::new(
                    crate::CellDiagnosticKind::ExecutionError,
                    message,
                ));
            }
        }
        let mut state = self.0.state.lock().unwrap();
        if state.deduplicate_images
            && let CellOutput::Media {
                content: image @ maka_agent_facts::capability::ContentBlock::Image { .. },
                detail,
            } = &output
            && state
                .output
                .iter()
                .any(|prior| matches!(prior, CellOutput::Media { content, detail: previous } if content == image && previous == detail))
        {
            return Ok(());
        }
        let added = cell_output_bytes(&output);
        charge_output_bytes(&mut state, added)?;
        state.output.push(output);
        Ok(())
    }

    /// Move an already-charged notification into the output queue (e.g. external Cell owner)
    /// without double-charging the Cell's lifetime Host output budget.
    pub fn emit_precharged(&self, output: CellOutput) {
        self.0.state.lock().unwrap().output.push(output);
    }

    pub fn set_max_output_bytes(&self, max_output_bytes: usize) {
        self.0.state.lock().unwrap().max_output_bytes = max_output_bytes;
    }

    pub fn yield_output(&self) {
        self.0.state.lock().unwrap().yielded = true;
        self.0.changed.notify_one();
    }

    pub async fn yielded(&self) {
        loop {
            let changed = self.0.changed.notified();
            if self.0.state.lock().unwrap().yielded {
                return;
            }
            changed.await;
        }
    }

    pub fn take_output(&self) -> Vec<CellOutput> {
        let mut state = self.0.state.lock().unwrap();
        state.yielded = false;
        std::mem::take(&mut state.output)
    }

    pub fn notify(&self, text: String) -> Result<(), CellDiagnostic> {
        let closed = self.0.notification_gate.0.lock().unwrap();
        if *closed {
            return Err(CellDiagnostic::new(
                crate::CellDiagnosticKind::ExecutionError,
                "notification Run is closed",
            ));
        }
        if text.trim().is_empty() {
            return Err(CellDiagnostic::new(
                crate::CellDiagnosticKind::ExecutionError,
                "notify expects non-empty text",
            ));
        }
        let mut state = self.0.state.lock().unwrap();
        charge_output_bytes(&mut state, OUTPUT_SLOT_OVERHEAD.saturating_add(text.len()))?;
        state.notifications.push_back(text);
        self.0.notification_ready.notify_one();
        Ok(())
    }

    pub async fn notified(&self) {
        loop {
            let ready = self.0.notification_ready.notified();
            if !self.0.state.lock().unwrap().notifications.is_empty() {
                return;
            }
            ready.await;
        }
    }

    pub fn take_notifications(&self) -> VecDeque<String> {
        std::mem::take(&mut self.0.state.lock().unwrap().notifications)
    }

    pub fn has_notifications(&self) -> bool {
        !self.0.state.lock().unwrap().notifications.is_empty()
    }
}

fn charge_output_bytes(state: &mut State, added: usize) -> Result<(), CellDiagnostic> {
    let next = state
        .emitted_bytes
        .checked_add(added)
        .filter(|total| *total <= state.max_output_bytes)
        .ok_or_else(|| {
            CellDiagnostic::new(
                crate::CellDiagnosticKind::ExecutionError,
                format!(
                    "Cell output exceeded the Host limit of {} bytes; filter or narrow output inside the script",
                    state.max_output_bytes
                ),
            )
        })?;
    state.emitted_bytes = next;
    Ok(())
}

const OUTPUT_SLOT_OVERHEAD: usize = std::mem::size_of::<CellOutput>();

fn cell_output_bytes(output: &CellOutput) -> usize {
    let payload = match output {
        CellOutput::Text { text } => text.len(),
        CellOutput::Image { image } => image.mime_type.len().saturating_add(256),
        CellOutput::Audio { audio } => audio.mime_type.len().saturating_add(256),
        CellOutput::Video { video } => video.mime_type.len().saturating_add(256),
        CellOutput::Media { content, .. } => match content {
            maka_agent_facts::capability::ContentBlock::Text { text } => text.len(),
            maka_agent_facts::capability::ContentBlock::Image { data, mime_type }
            | maka_agent_facts::capability::ContentBlock::Audio { data, mime_type } => {
                data.len().saturating_add(mime_type.len())
            }
            maka_agent_facts::capability::ContentBlock::Resource {
                uri,
                mime_type,
                text,
                blob,
            } => uri
                .len()
                .saturating_add(mime_type.as_ref().map_or(0, String::len))
                .saturating_add(text.as_ref().map_or(0, String::len))
                .saturating_add(blob.as_ref().map_or(0, String::len)),
            maka_agent_facts::capability::ContentBlock::ResourceLink { uri, .. } => uri.len(),
            maka_agent_facts::capability::ContentBlock::Unknown { .. } => 256,
        },
    };
    OUTPUT_SLOT_OVERHEAD.saturating_add(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CellDiagnosticKind;
    use maka_agent_facts::capability::ContentBlock;

    const VALID_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn emit_rejects_empty_and_corrupt_media_without_poisoning_output() {
        let context = CellContext::new(CellStore::temporary().unwrap(), vec![]).unwrap();

        let empty_jpeg = context
            .emit(CellOutput::Media {
                content: ContentBlock::Image {
                    data: String::new(),
                    mime_type: "image/jpeg".into(),
                },
                detail: None,
            })
            .expect_err("empty jpeg must be rejected");
        assert_eq!(empty_jpeg.kind, CellDiagnosticKind::ExecutionError);

        let truncated_jpeg = context
            .emit(CellOutput::Media {
                content: ContentBlock::Image {
                    data: "/9j/4AAQ".into(),
                    mime_type: "image/jpeg".into(),
                },
                detail: None,
            })
            .expect_err("truncated jpeg without dimensions must be rejected");
        assert_eq!(truncated_jpeg.kind, CellDiagnosticKind::ExecutionError);

        let mismatched_mime = context
            .emit(CellOutput::Media {
                content: ContentBlock::Image {
                    data: VALID_PNG_B64.into(),
                    mime_type: "image/jpeg".into(),
                },
                detail: None,
            })
            .expect_err("png bytes declared as jpeg must be rejected");
        assert_eq!(mismatched_mime.kind, CellDiagnosticKind::ExecutionError);

        let empty_audio = context
            .emit(CellOutput::Media {
                content: ContentBlock::Audio {
                    data: String::new(),
                    mime_type: "audio/wav".into(),
                },
                detail: None,
            })
            .expect_err("empty audio must be rejected");
        assert_eq!(empty_audio.kind, CellDiagnosticKind::ExecutionError);

        let truncated_png = context
            .emit(CellOutput::Media {
                content: ContentBlock::Image {
                    data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB".into(),
                    mime_type: "image/png".into(),
                },
                detail: None,
            })
            .expect_err("24-byte truncated png without depth/color must be rejected");
        assert_eq!(truncated_png.kind, CellDiagnosticKind::ExecutionError);

        let avif_b64 = "AAAAGGZ0eXBhdmlmAAAAAGF2aWZtaWYxAAAAMG1ldGEAAAAAAAAAJOppcnAAAAAcaXBjbxAAABRpc3BlAAAAAAAAAAEAAAAB";
        let unsupported_avif = context
            .emit(CellOutput::Media {
                content: ContentBlock::Image {
                    data: avif_b64.into(),
                    mime_type: "image/avif".into(),
                },
                detail: None,
            })
            .expect_err("non-preparable avif must be rejected");
        assert_eq!(unsupported_avif.kind, CellDiagnosticKind::ExecutionError);

        let png_as_audio = context
            .emit(CellOutput::Media {
                content: ContentBlock::Audio {
                    data: VALID_PNG_B64.into(),
                    mime_type: "audio/wav".into(),
                },
                detail: None,
            })
            .expect_err("png bytes declared as audio/wav must be rejected");
        assert_eq!(png_as_audio.kind, CellDiagnosticKind::ExecutionError);

        let png_as_video = context
            .emit(CellOutput::Media {
                content: ContentBlock::Resource {
                    uri: "maka://inline-video".into(),
                    mime_type: Some("video/mp4".into()),
                    text: None,
                    blob: Some(VALID_PNG_B64.into()),
                },
                detail: None,
            })
            .expect_err("png bytes declared as video/mp4 must be rejected");
        assert_eq!(png_as_video.kind, CellDiagnosticKind::ExecutionError);

        let empty_video = context
            .emit(CellOutput::Media {
                content: ContentBlock::Resource {
                    uri: "maka://inline-video".into(),
                    mime_type: Some("video/mp4".into()),
                    text: None,
                    blob: Some(String::new()),
                },
                detail: None,
            })
            .expect_err("empty video must be rejected");
        assert_eq!(empty_video.kind, CellDiagnosticKind::ExecutionError);

        assert!(context.take_output().is_empty());

        context
            .emit(CellOutput::Media {
                content: ContentBlock::Image {
                    data: VALID_PNG_B64.into(),
                    mime_type: "IMAGE/PNG".into(),
                },
                detail: None,
            })
            .expect("valid png should succeed");
        let outputs = context.take_output();
        assert_eq!(outputs.len(), 1);
        assert!(matches!(
            &outputs[0],
            CellOutput::Media {
                content: ContentBlock::Image { mime_type, .. },
                ..
            } if mime_type == "image/png"
        ));
    }
}
