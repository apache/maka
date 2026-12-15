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

pub(super) struct Steering {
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
        Self {
            artifacts,
            scope,
            language,
            inputs,
            task,
            cancellation,
            material_root,
            resources,
            structured_files,
        }
    }
    pub async fn ready(&self) -> Result<(), Error> {
        tokio::select! {
            biased;
            () = self.cancellation.cancelled() => std::future::pending().await,
            ready = self.inputs.steering_ready(self.task) => ready,
        }
    }
    pub async fn take(&mut self) -> Result<Option<Value>, Error> {
        let Some(content) = self.inputs.take_steering(self.task).await? else {
            return Ok(None);
        };
        if self.cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut materials = attachments::prepare(
            &self.artifacts,
            &self.scope,
            &content,
            self.language,
            &self.cancellation,
            &self.material_root,
        )
        .await?;
        if !self.structured_files {
            materials.append_files_to_message();
        }
        let value = serde_json::json!({
            "message": materials.message,
            "images": materials.images,
            "files": materials.files,
        });
        if self.cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if let Some(dir) = materials.handoff() {
            self.resources.record_materialized_dir(dir);
        }
        Ok(Some(value))
    }
}
