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

//! The durable Host queue is the only input authority; native writes never create messages.
use super::*;
use maka_agent_state::artifacts::{ArtifactStore, SessionScope};

pub(super) enum Steering {
    Local(Box<LocalSteering>),
    Remote {
        cancellation: CancellationToken,
        notify: Arc<tokio::sync::Notify>,
        queue: Arc<std::sync::Mutex<std::collections::VecDeque<Value>>>,
    },
}

pub(super) struct LocalSteering {
    artifacts: ArtifactStore,
    scope: SessionScope,
    language: maka_agent_facts::language::Language,
    inputs: Arc<dyn Inputs>,
    task: maka_agent_facts::durable::ExternalTaskId,
    cancellation: CancellationToken,
    material_root: PathBuf,
    resources: Arc<CallResources>,
    structured_files: bool,
}

impl Steering {
    #[expect(
        clippy::too_many_arguments,
        reason = "steering binds one external turn's artifacts, cancellation, and cleanup custody"
    )]
    pub fn new(
        artifacts: ArtifactStore,
        scope: SessionScope,
        language: maka_agent_facts::language::Language,
        cancellation: CancellationToken,
        inputs: Arc<dyn Inputs>,
        task: maka_agent_facts::durable::ExternalTaskId,
        material_root: PathBuf,
        resources: Arc<CallResources>,
        structured_files: bool,
    ) -> Self {
        Self::Local(Box::new(LocalSteering {
            artifacts,
            scope,
            language,
            inputs,
            task,
            cancellation,
            material_root,
            resources,
            structured_files,
        }))
    }

    pub fn remote(
        cancellation: CancellationToken,
        notify: Arc<tokio::sync::Notify>,
        queue: Arc<std::sync::Mutex<std::collections::VecDeque<Value>>>,
    ) -> Self {
        Self::Remote {
            cancellation,
            notify,
            queue,
        }
    }

    pub async fn ready(&self) -> Result<(), Error> {
        match self {
            Self::Local(local) => tokio::select! {
                biased;
                () = local.cancellation.cancelled() => std::future::pending().await,
                ready = local.inputs.steering_ready(local.task) => ready,
            },
            Self::Remote {
                cancellation,
                notify,
                queue,
            } => loop {
                if !queue.lock().expect("remote steering queue").is_empty() {
                    return Ok(());
                }
                let notified = notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !queue.lock().expect("remote steering queue").is_empty() {
                    return Ok(());
                }
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => return std::future::pending().await,
                    () = notified => {}
                }
            },
        }
    }

    pub async fn take(&mut self) -> Result<Option<Value>, Error> {
        match self {
            Self::Local(local) => {
                let Some(content) = local.inputs.take_steering(local.task).await? else {
                    return Ok(None);
                };
                if local.cancellation.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let mut materials = attachments::prepare(
                    &local.artifacts,
                    &local.scope,
                    &content,
                    local.language,
                    &local.cancellation,
                    &local.material_root,
                )
                .await?;
                if !local.structured_files {
                    materials.append_files_to_message();
                }
                let value = serde_json::json!({
                    "message": materials.message,
                    "images": materials.images,
                    "files": materials.files,
                });
                if local.cancellation.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                if let Some(dir) = materials.handoff() {
                    local.resources.record_materialized_dir(dir);
                }
                Ok(Some(value))
            }
            Self::Remote {
                cancellation,
                queue,
                ..
            } => {
                if cancellation.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                Ok(queue.lock().expect("remote steering queue").pop_front())
            }
        }
    }
}
