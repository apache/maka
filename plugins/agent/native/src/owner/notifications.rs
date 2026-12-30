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

//! Background follow-ups use the original Agent admission gate and durable queue.
use super::send::PinCapture;
use super::*;
use maka_agent_facts::durable::{ExecutionIdentity, FactId, RunId, UnixMillis};
use maka_agent_facts::message::MessageOrigin;
use maka_agent_state::{
    ContentBlob,
    queue::{
        MessageResolution, Placement as QueuePlacement, PreparedEnqueue, PreparedRequest,
        QueueCommand, QueueEdit, RequestId,
    },
};

#[derive(Clone)]
pub(super) struct WakeSource {
    pub(super) run: RunId,
    pub(super) worker: String,
    pub(super) revision: u64,
    pub(super) older_review: bool,
}

impl WakeSource {
    pub(super) fn origin(&self) -> MessageOrigin {
        MessageOrigin::BakaWorker {
            session_id: self.worker.clone(),
            run_id: Some(self.run),
        }
    }
}

pub(super) enum NotificationAdmission {
    Queued(Box<PreparedRequest>),
    Deferred,
    Superseded,
}

#[derive(Clone, Copy)]
pub(super) enum BackgroundGuard<'a> {
    Target(Option<&'a ScheduledTarget>),
    Watch {
        worker: &'a str,
        revision: u64,
        older_review: bool,
    },
}

/// Captured policy for background execution.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BackgroundApproval {
    pub(super) target: ScheduledTarget,
    pub(super) model: ModelSelection,
    pub(super) accepted_model: crate::model::AcceptedModel,
    pub(super) thinking_level: Option<ThinkingLevel>,
    pub(super) language: Language,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sandbox_ceiling: Option<maka_sandbox::Sandbox>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum NotificationBackend {
    Model {
        model: ModelSelection,
        thinking_level: Option<ThinkingLevel>,
    },
    Executor {
        selection: maka_agent_facts::executor::Selection,
    },
}
impl NotificationBackend {
    pub(super) fn preference(&self) -> BackendPreference {
        match self {
            Self::Model {
                model,
                thinking_level,
            } => BackendPreference::model(model.clone(), *thinking_level),
            Self::Executor { selection } => BackendPreference::Executor {
                selection: selection.clone(),
            },
        }
    }
    pub(super) fn from_preference(preference: &BackendPreference) -> Result<Self, String> {
        match preference {
            BackendPreference::Model {
                host_root_id,
                connection_id,
                model_id,
                service_tier,
                thinking_level,
            } => Ok(Self::Model {
                model: ModelSelection {
                    host_root_id: host_root_id.clone(),
                    connection_id: connection_id.clone(),
                    model_id: model_id.clone(),
                    service_tier: service_tier.clone(),
                },
                thinking_level: *thinking_level,
            }),
            BackendPreference::Executor { selection } if selection.executor == "external" => {
                Ok(Self::Executor {
                    selection: selection.clone(),
                })
            }
            BackendPreference::Executor { .. } => Err("notification_backend_unavailable".into()),
        }
    }
}

pub(crate) struct ReturnRoute {
    pub(super) backend: NotificationBackend,
    pub(super) model: Option<crate::model::AcceptedModel>,
    pub(crate) workspace: Workspace,
    pub(crate) binding: maka_sandbox::workspace::BindingStamp,
}
impl ReturnRoute {
    pub(crate) fn new(
        model: crate::model::AcceptedModel,
        workspace: Workspace,
        binding: maka_sandbox::workspace::BindingStamp,
    ) -> Self {
        let backend = NotificationBackend::Model {
            model: model.selection(),
            thinking_level: model.thinking_level,
        };
        Self {
            backend,
            model: Some(model),
            workspace,
            binding,
        }
    }
}
impl Owner {
    pub(crate) fn background<F, Fut>(&self, task: F)
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: std::future::Future<Output = ()> + std::marker::Send + 'static,
    {
        self.producers.spawn(task(self.stop.child_token()));
    }

    pub(crate) async fn producer(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let guard = self.producer_gate.lock().await;
        (!self.stop.is_cancelled()).then_some(guard)
    }

    pub(crate) async fn return_route(
        &self,
        source: &ExecutionIdentity,
    ) -> Result<ReturnRoute, String> {
        let view = self
            .session_run(&source.session_id, source.run_id)
            .await?
            .ok_or("notification_source_inactive")?;
        if view.spec.turn_id != source.turn_id || view.stopped || view.terminal.is_some() {
            return Err("notification_source_changed".into());
        }
        self.route_for_run(&view).await
    }

    pub(super) async fn route_for_run(
        &self,
        view: &maka_agent_state::fold::RunView,
    ) -> Result<ReturnRoute, String> {
        let session = self.session(&view.spec.session_id).await?;
        let permission = session.configuration.permission_basis();
        if permission != view.spec.permission_basis {
            return Err("notification_source_changed".into());
        }
        let workspace = session.configuration.workspace;
        let binding = permission.binding;
        let (backend, model) = self
            .notification_target(view.run, &view.spec.backend)
            .await?;
        Ok(ReturnRoute {
            backend,
            model,
            workspace,
            binding,
        })
    }

    pub(super) async fn notification_target(
        &self,
        run: RunId,
        backend: &maka_agent_facts::durable::BackendSpec,
    ) -> Result<(NotificationBackend, Option<crate::model::AcceptedModel>), String> {
        use maka_agent_facts::durable::BackendSpec;
        match backend {
            BackendSpec::Model { descriptor, .. } => {
                let bytes = self
                    .durable
                    .content(run, descriptor.clone())
                    .await
                    .map_err(|error| error.to_string())?;
                let model = crate::model::AcceptedModel::from_backend(backend, &bytes)
                    .map_err(public_error)?;
                Ok((
                    NotificationBackend::Model {
                        model: model.selection(),
                        thinking_level: model.thinking_level,
                    },
                    Some(model),
                ))
            }
            BackendSpec::Executor { selection, .. } if selection.executor == "external" => Ok((
                NotificationBackend::Executor {
                    selection: selection.clone(),
                },
                None,
            )),
            _ => Err("notification_backend_unavailable".into()),
        }
    }

    pub(super) async fn resolve_notification_route(
        &self,
        backend: NotificationBackend,
        session: &str,
        workspace: Workspace,
        binding: maka_sandbox::workspace::BindingStamp,
    ) -> Result<ReturnRoute, String> {
        match backend {
            NotificationBackend::Model {
                model,
                thinking_level,
            } => {
                let model = crate::model::Source::select(
                    self.configuration.clone(),
                    self.catalog.clone(),
                    self.credentials.clone(),
                    model,
                    thinking_level,
                    session.to_owned(),
                    self.revision.clone(),
                )
                .await
                .map_err(public_error)?;
                Ok(ReturnRoute::new(model.accepted, workspace, binding))
            }
            backend @ NotificationBackend::Executor { .. } => Ok(ReturnRoute {
                backend,
                model: None,
                workspace,
                binding,
            }),
        }
    }

    pub(crate) async fn prepare_notification(
        &self,
        source: &ExecutionIdentity,
        route: &ReturnRoute,
        identity: &str,
        render: impl FnOnce(Language) -> String,
        origin: MessageOrigin,
    ) -> Result<Option<PreparedRequest>, String> {
        let placement = if matches!(origin, MessageOrigin::SessionCompletion { .. })
            || matches!(&origin, MessageOrigin::Session { execution, .. } if execution == source && identity == super::external_recovery::recovery_request_id(source.run_id))
        {
            QueuePlacement::Completion {
                caller: source.run_id,
            }
        } else {
            QueuePlacement::Followup
        };
        self.prepare_notification_checked(
            &source.session_id,
            route,
            identity,
            render,
            origin,
            placement,
            None,
            None,
            UnixMillis(now() as i64),
        )
        .await
        .map_err(String::from)
    }

    pub(super) async fn prepare_baka_notification(
        &self,
        source: &ExecutionIdentity,
        route: &ReturnRoute,
        identity: &str,
        render: impl FnOnce(Language) -> String,
        wake: &WakeSource,
        effort: Option<&decisions::ClassifiedNotificationEffort>,
    ) -> Result<NotificationAdmission, String> {
        self.prepare_notification_inner(
            &source.session_id,
            route,
            identity,
            render,
            wake.origin(),
            QueuePlacement::Followup,
            BackgroundGuard::Watch {
                worker: &wake.worker,
                revision: wake.revision,
                older_review: wake.older_review,
            },
            effort,
            UnixMillis(now() as i64),
        )
        .await
        .map_err(String::from)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_notification_checked(
        &self,
        session_id: &str,
        route: &ReturnRoute,
        identity: &str,
        render: impl FnOnce(Language) -> String,
        origin: MessageOrigin,
        placement: QueuePlacement,
        boundary: Option<&ScheduledTarget>,
        effort: Option<&decisions::ClassifiedNotificationEffort>,
        at: UnixMillis,
    ) -> Result<Option<PreparedRequest>, send::CaptureError> {
        match self
            .prepare_notification_inner(
                session_id,
                route,
                identity,
                render,
                origin,
                placement,
                BackgroundGuard::Target(boundary),
                effort,
                at,
            )
            .await?
        {
            NotificationAdmission::Queued(request) => Ok(Some(*request)),
            NotificationAdmission::Deferred => Ok(None),
            NotificationAdmission::Superseded => {
                unreachable!("target admission has no watch")
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_notification_inner(
        &self,
        session_id: &str,
        route: &ReturnRoute,
        identity: &str,
        render: impl FnOnce(Language) -> String,
        origin: MessageOrigin,
        placement: QueuePlacement,
        guard: BackgroundGuard<'_>,
        effort: Option<&decisions::ClassifiedNotificationEffort>,
        at: UnixMillis,
    ) -> Result<NotificationAdmission, send::CaptureError> {
        if let Some(original) = self
            .durable
            .queue()
            .entry(session_id.to_owned(), RequestId(identity.into()))
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(NotificationAdmission::Queued(Box::new(original.request)));
        }
        if self.stop.is_cancelled() {
            return Err("agent_closed".to_owned().into());
        }
        let session = self.session(session_id).await?;
        if session.archived
            || session.configuration.workspace != route.workspace
            || session.configuration.binding != route.binding
        {
            return Ok(NotificationAdmission::Deferred);
        }
        let pins = PinCapture::Queued;
        // A current native scope owns preparation. The stored route only selects data;
        // current Session/workspace gates and the issuer determine actual authority.
        let native = self
            .services
            .request(
                maka_capabilities::call::Identity::Native,
                self.stop.child_token(),
            )
            .map_err(|e| e.to_string())?;
        let capture = self
            .capture_current_run(
                session_id,
                Some(route.backend.preference()),
                identity.to_owned(),
                pins,
                native.scope(),
            )
            .await;
        let cleanup = native.finish().await;
        let mut basis = send::finish_capture(capture, cleanup)?;
        if let Some(model) = &route.model {
            let current = basis
                .model
                .as_ref()
                .ok_or_else(|| "notification_model_unavailable".to_owned())?;
            if !model.same_execution_route(current) {
                return Err(send::CaptureError::RouteChanged);
            }
            basis.model = Some(model.clone());
        }
        let mut message: MessageInput = render(basis.language).into();
        let unprepared_content = message.clone();
        let submitted_content_digest = unprepared_content
            .content_digest()
            .map_err(|e| e.to_string())?;
        if let Some(classified) = effort
            && let Some(model) = basis.model.as_ref()
            && Self::model_supports_dynamic_effort(model)
            && model.same_execution_route(&classified.model)
            && model.thinking_level == classified.model.thinking_level
            && model.ephemeral_effort == classified.model.ephemeral_effort
            && model.declared_thinking_levels() == classified.model.declared_thinking_levels()
        {
            let recommendations = message.turn_recommendations.get_or_insert_with(|| {
                maka_agent_facts::input::TurnRecommendations {
                    tools: Vec::new(),
                    skills: Vec::new(),
                    skill_load_tool_declaration: None,
                    thinking_level: None,
                }
            });
            recommendations.thinking_level = Some(classified.level);
        }
        let source = RootSourceMessage {
            message: DeliveredMessage {
                origin: Some(origin),
                message_id: format!("m_{identity}"),
                submitted_content_digest,
                content: message,
            },
            unprepared_content,
            submitted_placement: Placement::CurrentTurn,
            disposition: MessageDisposition::TurnStarted,
            submitted_intent: None,
            from_channel: false,
        };
        self.enqueue_background_checked(
            session_id,
            source,
            &basis,
            identity,
            Default::default(),
            placement,
            false,
            guard,
            at,
        )
        .await
        .map(|request| match request {
            Some(request) => NotificationAdmission::Queued(Box::new(request)),
            None => NotificationAdmission::Superseded,
        })
        .map_err(Into::into)
    }

    /// Original requests are observed, never re-frozen from a stored execution grant.
    pub(crate) async fn admit_notification(
        &self,
        request: &PreparedRequest,
    ) -> Result<bool, String> {
        if request.spec.owner != self.run_owner() || !self.owns(&request.spec.session_id) {
            return Err("agent_queue_owner_invalid".into());
        }
        let original = self
            .durable
            .queue()
            .entry(request.spec.session_id.clone(), request.id.clone())
            .await
            .map_err(|e| e.to_string())?
            .ok_or("agent_notification_missing")?;
        // Queue edits may replace content while preserving the admitted identity.
        if original.request.message_id != request.message_id
            || original.request.spec.owner != request.spec.owner
            || original.request.spec.turn_id != request.spec.turn_id
        {
            return Err("agent_message_identity_changed".into());
        }
        Ok(!matches!(
            self.durable
                .queue()
                .resolve_message(request.spec.session_id.clone(), request.message_id.clone())
                .await
                .map_err(|e| e.to_string())?,
            MessageResolution::Missing
        ))
    }

    pub(super) async fn enqueue_background(
        &self,
        session: &str,
        source: RootSourceMessage,
        basis: &CapturedRun,
        key: &str,
        required_tools: BTreeSet<String>,
        steer: bool,
    ) -> Result<PreparedRequest, String> {
        self.enqueue_background_checked(
            session,
            source,
            basis,
            key,
            required_tools,
            QueuePlacement::Followup,
            steer,
            BackgroundGuard::Target(None),
            UnixMillis(now() as i64),
        )
        .await
        .map(|request| request.expect("unconditional enqueue"))
    }
    #[allow(clippy::too_many_arguments)]
    async fn enqueue_background_checked(
        &self,
        session: &str,
        source: RootSourceMessage,
        basis: &CapturedRun,
        key: &str,
        required_tools: BTreeSet<String>,
        mut placement: QueuePlacement,
        steer: bool,
        guard: BackgroundGuard<'_>,
        at: UnixMillis,
    ) -> Result<Option<PreparedRequest>, String> {
        let _ordered = self.runs.ordered(session).await;
        let queue = self.durable.queue();
        if let Some(original) = queue
            .entry(session.to_owned(), RequestId(key.into()))
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(Some(original.request));
        }
        if let Some(MessageOrigin::BakaWorker {
            session_id,
            run_id: Some(run),
        }) = &source.message.origin
        {
            use maka_agent_facts::message::{finished_run_identity, worker_wake_identity};
            let wake = worker_wake_identity(session_id, *run);
            let completion = finished_run_identity(session_id, *run);
            let other = if key == wake {
                Some(completion)
            } else if key == completion {
                Some(wake)
            } else {
                None
            };
            let older_review = matches!(
                guard,
                BackgroundGuard::Watch {
                    older_review: true,
                    ..
                }
            );
            if let Some(other) = other
                && queue
                    .has_effective_entry(session.to_owned(), RequestId(other), older_review)
                    .await
                    .map_err(|e| e.to_string())?
            {
                return Ok(None);
            }
        }
        self.validate_background(basis).await?;
        let current = self.session(session).await?;
        basis.validate_background_target(
            &current,
            self.scheduler.investigation_profile(&current.id),
        )?;
        if let BackgroundGuard::Target(Some(boundary)) = &guard {
            discovery::check_target(&current, boundary)?;
        }
        let native = self
            .services
            .request(
                maka_capabilities::call::Identity::Native,
                self.stop.child_token(),
            )
            .map_err(|e| e.to_string())?;
        let native = match &basis.background_sandbox_ceiling {
            Some(ceiling) => native.with_sandbox_floor(ceiling)?,
            None => native,
        };
        let frozen = self
            .freeze_background_request(session, source, basis, required_tools, key, native.scope())
            .await;
        let cleanup = native.finish().await;
        let (request, contents): (PreparedRequest, Vec<ContentBlob>) = match (frozen, cleanup) {
            (Ok(frozen), Ok(())) => frozen,
            (Err(error), Ok(())) => return Err(error),
            (result, Err(cleanup)) => {
                return Err(format!(
                    "{}; background request cleanup: {cleanup}",
                    result.err().unwrap_or_default()
                ));
            }
        };
        if steer {
            let control = self.runs.state().await.controls.get(session).cloned();
            if let Some(control) = control
                && control.basis.model.is_some()
                && let Some(view) = self.session_run(session, control.execution.run_id).await?
                && !view.stopped
                && view.terminal.is_none()
                && view
                    .spec
                    .accepts_steering_from(&request.spec)
                    .map_err(|error| error.to_string())?
            {
                placement = QueuePlacement::Steering {
                    run: view.run,
                    expected_head: maka_agent_state::Head::from(&view),
                };
            }
        }
        let current = queue
            .read(session.to_owned())
            .await
            .map_err(|e| e.to_string())?;
        let digest = Sha256::digest(format!("background-enqueue/{session}/{key}").as_bytes());
        let id = FactId::try_from(Uuid::from_bytes(
            digest[..16].try_into().expect("SHA-256 prefix"),
        ))
        .map_err(str::to_owned)?;
        let command = QueueCommand {
            id,
            at,
            expected_revision: current.revision,
            edit: QueueEdit::Enqueue {
                request: Box::new(request.clone()),
                placement,
            },
        };
        match guard {
            BackgroundGuard::Watch {
                worker, revision, ..
            } => {
                let enqueue = PreparedEnqueue {
                    session: session.to_owned(),
                    command,
                    contents,
                    followup: None,
                };
                if !self.enqueue_baka_wake(worker, revision, enqueue).await? {
                    return Ok(None);
                }
            }
            BackgroundGuard::Target(_) => {
                queue
                    .execute(session.to_owned(), command, contents)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        self.wake_notify.notify_one();
        Ok(Some(request))
    }
}
