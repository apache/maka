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

//! A call-bound native Computer capability. Serializable identities and observations do not mint it.
use crate::permissions::Access;
use futures_util::future::BoxFuture;
use maka_agent_api::session::ResolvedConfiguration;
use maka_agent_facts::language::Language;
use maka_agent_facts::{
    artifact::Artifact,
    interaction::*,
    tools::{ToolCallContext, ToolError},
};
use maka_event_log::root_store::DataChange;
use maka_host_runtime::application::Context;
use maka_plugin_core::operation::RecoveryRef;
use std::sync::Arc;

/// Exactly one actual caller capsule crosses the local Host boundary.
pub enum NativeCallContext {
    Agent(Arc<dyn NativeCallAccess>),
    Computer(Arc<dyn ComputerAccess>),
}
impl NativeCallContext {
    pub fn access(&self) -> &dyn NativeCallAccess {
        match self {
            Self::Agent(access) => access.as_ref(),
            Self::Computer(access) => access.as_ref(),
        }
    }
    pub fn computer(&self) -> Option<Arc<dyn ComputerAccess>> {
        match self {
            Self::Computer(access) => Some(access.clone()),
            Self::Agent(_) => None,
        }
    }
}

pub struct RoomResource {
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub struct RenderedSessionResource {
    pub markdown: String,
    pub through: Option<u64>,
    pub terminal_run: Option<maka_agent_facts::durable::RunId>,
}
pub trait NativeCallAccess: Access {
    fn read_joined_room<'a>(
        &'a self,
        address: &'a maka_agent_facts::read::QualifiedResourceAddress,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<Option<RoomResource>, ToolError>>;
    fn call(&self) -> &ToolCallContext;
    /// Original data owner observation; live capability and Root checks still apply.
    fn run_owner(&self) -> &maka_agent_facts::durable::RunOwner;
    fn target(&self) -> &maka_agent_facts::durable::AuthorizationObligation;
    fn language(&self) -> Language;
    fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>>;
    /// What the Run holds before any grant. A tool that asks per call gets a
    /// wider floor so that a grant can reach the Run's approval ceiling; its
    /// base sandbox stays within this.
    fn permission_ceiling(&self) -> &maka_sandbox::Sandbox;
    /// The pre-grant sandbox for a PTY input call dispatched with a wider file ceiling.
    fn file_approval_base(&self) -> Option<&maka_sandbox::Sandbox>;
    /// Validate actual Host dispatch, original native caller intent and original custody.
    /// Bind canonical original-reference evidence only; do not fabricate a provider outcome.
    fn bind_original<'a>(
        &'a self,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<RecoveryRef, ToolError>>;
    /// Restricts Read/VideoView calls to Maka resources only (no workspace disk paths).
    fn resources_only(&self) -> bool {
        false
    }
    fn authorize_session_read<'a>(
        &'a self,
        session_id: &'a str,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<(), ToolError>>;
    fn render_session_resource<'a>(
        &'a self,
        session_id: &'a str,
        through: Option<u64>,
        before: Option<&'a str>,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<RenderedSessionResource, ToolError>>;
    fn claim_session_read_completion<'a>(
        &'a self,
        _session_id: &'a str,
        _run: maka_agent_facts::durable::RunId,
        _context: &'a Context,
    ) -> BoxFuture<'a, Result<(), ToolError>> {
        Box::pin(async { Ok(()) })
    }
    fn read_external_history<'a>(
        &'a self,
        task_id: &'a str,
        request: &'a maka_agent_facts::read::ReadRequest,
        budget: usize,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<maka_agent_facts::read::ReadPage, ToolError>>;
    fn human_handover_completed<'a>(
        &'a self,
        _request: &'a str,
    ) -> BoxFuture<'a, Result<InteractionRecord, ToolError>> {
        Box::pin(async {
            Err(ToolError::Failed(
                "Human handover settlement is unavailable in this context".into(),
            ))
        })
    }
    fn human_handover_timed_out<'a>(
        &'a self,
        _request: &'a str,
    ) -> BoxFuture<'a, Result<InteractionRecord, ToolError>> {
        Box::pin(async {
            Err(ToolError::Failed(
                "Human handover timeout settlement is unavailable in this context".into(),
            ))
        })
    }
}

/// Read-only policy for an already owned audio output. It cannot admit input
/// and does not keep the creating Run or its work pins alive.
pub trait SessionAudioRetention: Send + Sync {
    fn current(&self) -> BoxFuture<'_, Result<bool, ToolError>>;
}

/// Retained read authority for one actual Run. No input, consent publication,
/// original-call capsule or work lease can be obtained from this interface.
pub trait ComputerPreviewAccess: Send + Sync {
    fn execution(&self) -> &maka_agent_facts::durable::ExecutionIdentity;
    fn permission_basis(&self) -> maka_sandbox::workspace::PermissionBasis;
    fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>>;
    fn granted<'a>(&'a self, target: &'a GrantTarget) -> BoxFuture<'a, Result<(), ToolError>>;
}

pub struct ComputerRiskEvidence<'a> {
    pub action: &'a str,
    pub control_role: &'a str,
    pub control_semantics: &'a str,
}

pub trait ComputerAccess: NativeCallAccess {
    fn confirm_action<'a>(
        &'a self,
        surface: &'a maka_computer_use::cursor::Confirmation,
        prompt: maka_computer_use::ConfirmPrompt,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'a, Result<bool, ToolError>>;
    fn assess_risk<'a>(
        &'a self,
        evidence: ComputerRiskEvidence<'a>,
        context: &'a Context,
        cancel: &'a tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'a, Result<Option<f64>, ToolError>>;
    /// Observe the creating Run's lifetime, never its settled input obligation.
    fn run_current(&self) -> BoxFuture<'_, Result<(), ToolError>>;
    fn retain_preview<'a>(
        &'a self,
        basis: &'a maka_sandbox::workspace::PermissionBasis,
    ) -> BoxFuture<'a, Result<Arc<dyn ComputerPreviewAccess>, ToolError>>;
    fn file_sandbox_floor(&self) -> BoxFuture<'_, Result<maka_sandbox::Sandbox, ToolError>>;

    fn session_audio_retention<'a>(
        &'a self,
        basis: &'a maka_sandbox::workspace::PermissionBasis,
    ) -> BoxFuture<'a, Result<Arc<dyn SessionAudioRetention>, ToolError>>;
    fn boundary(
        &self,
    ) -> BoxFuture<'_, Result<maka_plugin_core::authorization::Boundary, ToolError>>;
    fn client_grant<'a>(
        &'a self,
        target: &'a GrantTarget,
    ) -> BoxFuture<'a, Result<Option<SessionGrant>, ToolError>>;
    /// Real native OS observation; this completes a notification, not an Agent permission grant.
    fn system_permission_observed<'a>(
        &'a self,
        request: &'a str,
        grants: Vec<SystemPermissionGrant>,
    ) -> BoxFuture<'a, Result<InteractionRecord, ToolError>>;
    /// The producer's artifact is committed with its original Host result receipt.
    fn prepare_artifact<'a>(
        &'a self,
        original: &'a RecoveryRef,
        artifact: Artifact,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<DataChange, ToolError>>;
}
