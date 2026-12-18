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

//! Scope a detached Chat wire prefix to the exact predecessor publication.
use super::{DriverModel, RunError};
use maka_agent_engine::preparation::{self, RequestSource, SharedSnapshot};
use maka_agent_facts::{
    accounting::Outcome,
    durable::{ContentRef, ModelAttemptId, RequestSpec, RunId, RunOwner, StepId},
    history_snapshot::HistoryCut,
};
use maka_agent_state::{ContentBlob, fold::RunView};
use maka_model::ChatWirePrefix;

#[derive(PartialEq, Eq)]
pub(super) struct Scope {
    run: RunId,
    control: u64,
    base: HistoryCut,
    surface: ContentRef,
    tools: Option<ContentRef>,
    provider: String,
    baseline: Option<ContentRef>,
    checkpoint: Option<String>,
}

impl Scope {
    pub(super) fn new(
        view: &RunView,
        source: &RequestSource,
        surface: &ContentRef,
        tools: Option<&ContentRef>,
        baseline: Option<&ContentRef>,
        checkpoint: Option<&str>,
        model: &maka_agent_engine::PreparedModel,
    ) -> Result<Self, RunError> {
        Ok(Self {
            run: view.run,
            control: view.control_version,
            base: source.cut.clone(),
            surface: surface.clone(),
            tools: tools.cloned(),
            provider: maka_agent_engine::digest(&(
                preparation::route_identity(&model.provider)?,
                &model.options,
                model.input_modalities(),
                model.main_output_limit,
                view.spec.language,
            ))?,
            baseline: baseline.cloned(),
            checkpoint: checkpoint.map(str::to_owned),
        })
    }
}

pub(super) struct StepWirePrefix {
    scope: Scope,
    wire: ChatWirePrefix,
    step: StepId,
    publication: ContentRef,
    source: RequestSource,
    logical_root: String,
}

impl StepWirePrefix {
    pub(super) fn new(
        scope: Scope,
        wire: ChatWirePrefix,
        source: RequestSource,
        request: &RequestSpec,
        logical_root: String,
    ) -> Result<Self, RunError> {
        Ok(Self {
            scope,
            wire,
            step: request.step,
            publication: ContentBlob::json(request)?.reference().clone(),
            source,
            logical_root,
        })
    }

    pub(super) fn heap_bytes(&self) -> usize {
        let cut_bytes = |cut: &HistoryCut| {
            cut.session.capacity()
                + cut.digest.capacity()
                + cut.owner.namespace.0.capacity() * size_of::<uuid::Uuid>()
        };
        cut_bytes(&self.scope.base)
            + cut_bytes(&self.source.cut)
            + cut_bytes(&self.source.current)
            + self.scope.provider.capacity()
            + self
                .scope
                .baseline
                .as_ref()
                .map_or(0, |baseline| baseline.digest.capacity())
            + self.scope.checkpoint.as_ref().map_or(0, String::capacity)
            + self.scope.surface.digest.capacity()
            + self
                .scope
                .tools
                .as_ref()
                .map_or(0, |tools| tools.digest.capacity())
            + self.publication.digest.capacity()
            + self.logical_root.capacity()
    }

    pub(super) async fn extend(
        self,
        driver: &DriverModel,
        scope: &Scope,
        view: &RunView,
        attempt: ModelAttemptId,
        source: &RequestSource,
        snapshot: &SharedSnapshot,
    ) -> Result<Option<ChatWirePrefix>, RunError> {
        if &self.scope != scope
            || view.current_step != Some(self.step)
            || view.steps.get(&self.step) != Some(&self.publication)
            || view.current_attempt != Some(attempt)
            || view.retry_pending.is_some()
            || view.model_steered(attempt)
            || !view.attempts.get(&attempt).is_some_and(|attempt| {
                attempt.step == self.step
                    && attempt.has_tools
                    && attempt.recovery.is_none()
                    && attempt.retry.is_none()
                    && attempt
                        .closed
                        .as_ref()
                        .is_some_and(|closed| closed.outcome == Outcome::Success)
            })
            || self.source.current_revision >= source.current_revision
            || self.source.current.through_sequence >= source.current.through_sequence
            || self.wire.messages() >= snapshot.layout().message_count
        {
            return Ok(None);
        }
        let history = &driver.history;
        if history
            .capture_at(self.source.current.through_sequence)
            .await?
            != self.source.current
            || history
                .run_revision_through(&source.current, view.run, source.current.through_sequence)
                .await?
                != source.current_revision
            || snapshot
                .prefix_identity(self.wire.messages())
                .await?
                .as_deref()
                != Some(self.logical_root.as_str())
        {
            return Ok(None);
        }
        Ok(Some(self.wire))
    }

    pub(super) fn into_handoff(self) -> WirePrefixHandoff {
        WirePrefixHandoff {
            owner: self.source.cut.owner,
            session: self.source.cut.session,
            wire: self.wire,
            logical_root: self.logical_root,
        }
    }
}

pub(super) struct WirePrefixHandoff {
    owner: RunOwner,
    session: String,
    wire: ChatWirePrefix,
    logical_root: String,
}

impl WirePrefixHandoff {
    #[cfg(test)]
    pub(super) fn from_parts(
        owner: RunOwner,
        session: String,
        wire: ChatWirePrefix,
        logical_root: String,
    ) -> Self {
        Self {
            owner,
            session,
            wire,
            logical_root,
        }
    }

    pub(super) fn owner(&self) -> &RunOwner {
        &self.owner
    }

    pub(super) fn session(&self) -> &str {
        &self.session
    }

    pub(super) fn heap_bytes(&self) -> usize {
        self.owner.namespace.0.capacity() * size_of::<uuid::Uuid>()
            + self.session.capacity()
            + self.logical_root.capacity()
    }

    pub(super) async fn extend(
        self,
        owner: &RunOwner,
        session: &str,
        codec: &str,
        snapshot: &SharedSnapshot,
    ) -> Result<Option<ChatWirePrefix>, RunError> {
        if &self.owner != owner
            || self.session != session
            || self.wire.codec() != codec
            || self.wire.messages() == 0
            || self.wire.messages() >= snapshot.layout().message_count
        {
            return Ok(None);
        }
        if snapshot
            .prefix_identity(self.wire.messages())
            .await?
            .as_deref()
            != Some(self.logical_root.as_str())
        {
            return Ok(None);
        }
        Ok(Some(self.wire))
    }
}
