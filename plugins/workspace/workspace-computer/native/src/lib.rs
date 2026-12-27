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

//! Session-owned Computer Use through the ordinary Host mutation lifecycle.
mod access;
mod browser_access;
mod browser_files;
mod effects;
mod goal;
mod safety;

mod preview;
mod sessions;
mod system_permission;

use futures_util::{FutureExt, future::BoxFuture};
use maka_agent_facts::tools::ToolError;
use maka_host_runtime::application::{
    Context, Handler, HandlerError, HandlerResult, HandlerValue, NativeActivation, NativeContext,
    NativeOwner, NativeRegistry,
};
use maka_plugin_core::work::resources::Resources;
use maka_workspace_api::computer::{self as api, Configuration};
use serde_json::Value;
use std::{collections::BTreeMap, panic::AssertUnwindSafe, sync::Arc};
use tokio_util::sync::CancellationToken;

/// The Host-validated native capability travels with the same in-process call.
/// Public identity remains an observation and cannot reconstruct this value.
#[derive(Clone)]
struct Call {
    scope: maka_capabilities::call::Scope,
    authority: Arc<dyn maka_agent_authority::computer::ComputerAccess>,
    operation: maka_plugin_core::operation::RecoveryRef,
}

struct Computer {
    store: Arc<maka_event_log::RootStore>,
    configuration: Configuration,
    sessions: sessions::Sessions,
    resources: Arc<Resources>,
    stopping: CancellationToken,
    tasks: tokio_util::task::TaskTracker,
    previews: preview::Feeds,
}
struct Service(Arc<Computer>);
pub fn provide(registry: &mut NativeRegistry) -> Result<(), String> {
    registry.insert(
        api::IMPLEMENTATION.into(),
        Arc::new(|context, input| {
            Box::pin(async move {
                match Computer::open(context, input) {
                    Ok(owner) => {
                        let owner = Arc::new(Service(owner));
                        NativeActivation {
                            exports: Ok(BTreeMap::from([(
                                api::EXPORT.into(),
                                maka_plugin_core::runtime::Published {
                                    contract: api::contract(),
                                    value: owner.clone() as Arc<dyn Handler>,
                                },
                            )])),
                            owner,
                        }
                    }
                    Err(error) => NativeActivation {
                        exports: Err(error),
                        owner: Arc::new(()),
                    },
                }
            })
        }),
    )
}
impl Computer {
    fn open(context: NativeContext, input: Value) -> Result<Arc<Self>, String> {
        if !jsonschema::validator_for(&api::configuration_schema())
            .expect("Computer schema")
            .is_valid(&input)
        {
            return Err("computer_configuration_invalid".into());
        }
        let configuration: Configuration = serde_json::from_value(input).map_err(message)?;
        let tasks = tokio_util::task::TaskTracker::new();
        let sessions = sessions::Sessions::default();
        let persistence = context
            .persistence()
            .ok_or("computer_requires_persistence")?;
        let owner = Arc::new(Self {
            store: persistence.store().clone(),
            configuration,
            sessions,
            previews: Default::default(),
            resources: Arc::new(Resources::default()),
            stopping: CancellationToken::new(),
            tasks,
        });
        Ok(owner)
    }
    async fn call(
        self: &Arc<Self>,
        name: &str,
        input: Value,
        context: Context,
    ) -> Result<HandlerValue, ToolError> {
        if matches!(
            name,
            "watchStage" | "watchFrames" | "readFrame" | "presentTarget"
        ) {
            return preview::call(self, name, input, &context).await;
        }
        let authority = context
            .native_context::<maka_agent_authority::computer::NativeCallContext>()
            .and_then(|context| context.computer())
            .ok_or_else(|| failed("Computer Use requires its original native call capability"))?;
        let invocation = authority.call().execution.clone();
        self.store
            .session_for_work(
                context
                    .work_custody()
                    .ok_or_else(|| failed("Computer Use requires original Root work custody"))?
                    .as_ref(),
                &invocation.session_id,
            )
            .map_err(failed)?;
        if context.scope().identity.agent() != Some(&invocation) {
            return Err(failed("Computer capability belongs to another execution"));
        }

        let tool = match name {
            "desktop" => "Desktop",
            "bakadive" => "Bakadive",
            "browser" => "Browser",
            _ => return Err(failed("Unknown Computer method")),
        };
        let original = authority.bind_original(&context).await?;
        let call = Call {
            scope: context.scope().clone(),
            authority,
            operation: original,
        };
        let (configuration, language) = access::current(self, &call, tool).await?;
        let basis = configuration.permission_basis();
        let (epoch, run) = self.sessions.begin(self, &call, basis).await?;
        let cancel = context.scope().cancellation.child_token();
        let _guard = cancel.drop_guard_ref();
        let context = Arc::new(context);
        let operation = call.authority.call().operation_id.clone();
        let execute = async {
            let mut native = tokio::select! {biased;_=cancel.cancelled()=>return Err(failed("Computer call stopped")),native=run.native.lock()=>native};
            if run.stop.is_cancelled()
                || call.authority.current().await?.permission_basis() != basis
            {
                return Err(failed("Run ended"));
            }
            let safety = Arc::new(safety::Policy {
                call: call.clone(),
                context: context.clone(),
                stop: cancel.clone(),
                tool,
                basis,
                surface: native.confirmation.clone(),
            });
            if native.emergency_stopped() {
                drop(native);
                self.sessions
                    .end(&invocation.session_id, &epoch, sessions::End::Interrupted);
                return Err(failed("Computer run interrupted"));
            }
            let mut value = if name == "desktop" {
                let request: api::DesktopRequest = serde_json::from_value(input).map_err(failed)?;
                let required = maka_computer_use::system_permission::required(&request);
                if !required.is_empty() && maka_computer_use::system_permission::supported() {
                    system_permission::ensure(self, &call, basis, required, &operation, &cancel)
                        .await?;
                }
                native
                    .desktop(self.configuration.desktop, request, safety, cancel.clone())
                    .await?
            } else if name == "bakadive" {
                let request: api::BakadiveRequest =
                    serde_json::from_value(input).map_err(failed)?;
                if maka_computer_use::system_permission::supported() {
                    let required =
                        &[maka_agent_facts::interaction::SystemPermissionGrant::Accessibility];
                    system_permission::ensure(self, &call, basis, required, &operation, &cancel)
                        .await?;
                }
                let model = Arc::new(goal::Model {
                    call: call.clone(),
                    context: context.clone(),
                });
                native
                    .bakadive(request.goal, model, safety, cancel.clone(), language)
                    .await?
            } else {
                use maka_computer_use as cua;
                let request: api::BrowserRequest = serde_json::from_value(input).map_err(failed)?;
                if request
                    .steps
                    .iter()
                    .any(|s| matches!(s, api::BrowserStep::EvalJs { .. }))
                    && browser_access::ceiling(call.scope.sandbox_floor())
                        != maka_sandbox::Network::Allowed
                {
                    return Err(failed(
                        "Page scripts require unrestricted caller network access",
                    ));
                }
                let active = cancel.child_token();
                let _active = active.drop_guard_ref();
                let access = browser_access::Access::new(
                    self.clone(),
                    call.clone(),
                    basis,
                    cancel.clone(),
                    Some(context.resource_capturer()),
                );
                let group_title = if request
                    .steps
                    .iter()
                    .any(|step| matches!(step, api::BrowserStep::Open { .. }))
                {
                    self.store
                        .get_session::<Value>(&invocation.session_id)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|record| {
                            record.configuration["title"]
                                .as_str()
                                .map(str::trim)
                                .filter(|title| !title.is_empty())
                                .map(str::to_owned)
                        })
                } else {
                    None
                };
                let mut scope = cua::InvocationContext::new(
                    &invocation.session_id,
                    &invocation.turn_id,
                    cua::ExecutionCorrelation::new(invocation.run_id.to_string())
                        .map_err(failed)?,
                )
                .with_operation_id(operation)
                .with_browser_authorization(access)
                .with_browser_asset_files(run.files.clone())
                .with_operation_settlement(Arc::new(effects::Pending(self.tasks.clone())))
                .with_safety(safety);
                if let Some(title) = group_title {
                    scope = scope.with_browser_group_title(title);
                }
                native
                    .browser(
                        request,
                        &self.configuration.browsers,
                        &scope,
                        &cancel,
                        language,
                    )
                    .await?
            };
            let target = value["target"]
                .as_str()
                .and_then(|id| epoch.preview.target(id));
            drop(native);
            if matches!(value["stop"]["reason"].as_str(), Some("emergency")) {
                self.sessions
                    .end(&invocation.session_id, &epoch, sessions::End::Interrupted);
            }
            let frame = value["frame"].take();
            let mut reply: api::ComputerReply = serde_json::from_value(value).map_err(failed)?;
            if frame.is_null() {
                return Ok(HandlerValue::Json(
                    serde_json::to_value(reply).map_err(failed)?,
                ));
            }
            use base64::Engine;
            use maka_agent_facts::{
                artifact::{Artifact, ArtifactKind, ArtifactSource},
                attachment::StorageRef,
                tool_output::ImageOutput,
            };
            let width = frame["width"]
                .as_f64()
                .ok_or_else(|| failed("No frame width"))? as u32;
            let height = frame["height"]
                .as_f64()
                .ok_or_else(|| failed("No frame height"))? as u32;
            let encoded = frame["image"]
                .as_str()
                .ok_or_else(|| failed("No frame image"))?;
            let encoded = encoded.to_owned();
            let (encoded, bytes) = tokio::task::spawn_blocking(move || {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&encoded)
                    .map_err(failed)?;
                Ok::<_, ToolError>((encoded, bytes))
            })
            .await
            .map_err(failed)??;
            if let Some(target) = target {
                epoch.publish(
                    &invocation.session_id,
                    &target.id,
                    target.revision,
                    encoded,
                    width,
                    height,
                );
            }
            let id = format!("computer-{}", uuid::Uuid::new_v4());
            let mime_type = "image/jpeg".to_owned();
            let artifact = Artifact {
                id: id.clone(),
                session_id: invocation.session_id.clone(),
                turn_id: invocation.turn_id.clone(),
                created_at: maka_agent_authority::now(),
                name: format!("{tool}.jpg"),
                kind: ArtifactKind::Image,
                size_bytes: bytes.len() as u64,
                mime_type: Some(mime_type.clone()),
                source: ArtifactSource::SessionEffect,
                summary: None,
            };
            reply.frame = Some(api::ComputerFrame {
                width,
                height,
                image: ImageOutput {
                    detail: None,
                    mime_type,
                    reference: StorageRef::SessionFile {
                        session_id: invocation.session_id.clone(),
                        relative_path: id,
                    },
                },
            });
            let change = call
                .authority
                .prepare_artifact(&call.operation, artifact, bytes)
                .await?;
            context
                .complete_change(serde_json::to_value(reply).map_err(failed)?, change)
                .map_err(failed)
        };
        tokio::pin!(execute);
        tokio::select! {biased;result=&mut execute=>result,_=run.stop.cancelled()=>{cancel.cancel();execute.await}}
    }
}
impl Handler for Service {
    fn call(
        &self,
        name: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let owner = self.0.clone();
        Box::pin(async move {
            if owner.stopping.is_cancelled() || context.scope().cancellation.is_cancelled() {
                return Err(HandlerError::from("computer_closed".to_owned()));
            }
            // Viewer subscriptions must not prevent Host/configuration retirement.
            // Their original request tickets and tracked cleanup still join at close.
            let viewer = matches!(name.as_str(), "watchStage" | "watchFrames" | "readFrame");
            let mut owned = if viewer {
                None
            } else {
                Some(
                    owner
                        .resources
                        .reserve()
                        .map_err(|error| HandlerError::from(message(error)))?,
                )
            };
            let mut caller = context
                .scope()
                .resources
                .reserve()
                .map_err(|error| HandlerError::from(message(error)))?;
            // The original accepted worker retains both cleanup fences if its observer disappears.
            let tasks = owner.tasks.clone();
            tasks
                .spawn(async move {
                    if let Some(ticket) = &mut owned {
                        ticket.start();
                    }
                    caller.start();
                    let result = AssertUnwindSafe(owner.call(&name, input, context))
                        .catch_unwind()
                        .await;
                    let cleanup = match &result {
                        Err(_) => Err("Computer worker panicked".into()),
                        Ok(Err(
                            e @ (ToolError::Persistence(_)
                            | ToolError::CleanupUnconfirmed(_)
                            | ToolError::OperationCleanupUnconfirmed { .. }),
                        )) => Err(message(e)),
                        _ => Ok(()),
                    };
                    if let Some(ticket) = owned {
                        ticket.complete(cleanup.clone());
                    }
                    caller.complete(cleanup);
                    result
                        .map_err(|_| HandlerError::Unknown {
                            diagnostic: "Computer worker panicked".into(),
                        })?
                        .map_err(|error| match error {
                            ToolError::OutcomeUnknown(_)
                            | ToolError::OperationUnknown { .. }
                            | ToolError::Persistence(_)
                            | ToolError::CleanupUnconfirmed(_)
                            | ToolError::OperationCleanupUnconfirmed { .. } => {
                                HandlerError::Unknown {
                                    diagnostic: message(error),
                                }
                            }
                            error => HandlerError::from(message(error)),
                        })
                })
                .await
                .map_err(|error| HandlerError::Unknown {
                    diagnostic: message(error),
                })?
        })
    }
}
impl NativeOwner for Service {
    fn execution_basis(&self) -> Option<Value> {
        let root = self.0.store.owned_root().ok()?;
        serde_json::to_value((root.root_id(), &self.0.configuration)).ok()
    }
    fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        (!self.0.resources.has_pending()).then(|| Box::new(()) as _)
    }
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        let owner = self.0.clone();
        owner.stopping.cancel();
        owner.tasks.close();
        Box::pin(async move {
            owner.tasks.wait().await;
            owner.resources.settle().await.map_err(message)
        })
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.0.stopping.cancel();
        self.0.tasks.close();
    }
}
fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}
fn failed(error: impl std::fmt::Display) -> ToolError {
    ToolError::Failed(message(error))
}
