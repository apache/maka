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

use super::*;
use futures_util::future::BoxFuture;
use maka_agent_authority::{
    computer::{NativeCallAccess, NativeCallContext},
    permissions::{Access, PermissionGrant},
};
use maka_agent_facts::{
    durable::{AuthorizationObligation, RunOwner},
    interaction::{InteractionOutcome, InteractionRecord, PermissionSource},
};
use maka_agent_ports::execution::Interactions;
use maka_host_runtime::application::Context;
use maka_plugin_core::operation::RecoveryRef;
use maka_sandbox::workspace::PermissionBasis;

const INTERACTIVE: &str = "Interactive approval requires a live Agent turn";

pub(super) struct Call {
    owner: Arc<Owner>,
    pub(super) call: ToolCallContext,
    target: AuthorizationObligation,
    basis: PermissionBasis,
    pub(super) floor: Sandbox,
    run_owner: RunOwner,
    cancellation: CancellationToken,
    original: std::sync::OnceLock<RecoveryRef>,
}

impl Call {
    pub(super) fn new(tools: &AutomationTools, call: ToolCallContext, operation: Uuid) -> Self {
        Self {
            owner: tools.owner.clone(),
            run_owner: tools.owner.run_owner(),
            call,
            target: AuthorizationObligation::Cell {
                cell: tools.cell,
                operation,
            },
            basis: tools.config.permission_basis(),
            floor: tools.sandbox.clone(),
            cancellation: tools.cancellation.clone(),
            original: Default::default(),
        }
    }
}

impl Interactions for Call {
    fn execution(&self) -> &ExecutionIdentity {
        &self.call.execution
    }
    fn changes(&self) -> Result<tokio::sync::watch::Receiver<()>, String> {
        Err(INTERACTIVE.into())
    }
    fn read<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Option<InteractionRecord>, String>> {
        Box::pin(async { Err(INTERACTIVE.into()) })
    }
    fn establish<'a>(
        &'a self,
        _: &'a InteractionRecord,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        Box::pin(async { Err(INTERACTIVE.into()) })
    }
    fn commit_outcome<'a>(
        &'a self,
        _: &'a str,
        _: InteractionOutcome,
    ) -> BoxFuture<'a, Result<InteractionRecord, String>> {
        Box::pin(async { Err(INTERACTIVE.into()) })
    }
}
impl Access for Call {
    fn permission_request_original(&self) -> Result<Option<&RecoveryRef>, ToolError> {
        Ok(self.original.get())
    }
    fn live_configuration(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        self.current()
    }
    fn permission_grants<'a>(
        &'a self,
        target: &'a AuthorizationObligation,
        basis: &'a PermissionBasis,
        source: PermissionSource,
    ) -> BoxFuture<'a, Result<Vec<PermissionGrant>, ToolError>> {
        Box::pin(
            self.owner
                .permission_grants(self.execution(), target, basis, source),
        )
    }
}
impl NativeCallAccess for Call {
    fn read_joined_room<'a>(
        &'a self,
        address: &'a maka_agent_facts::read::QualifiedResourceAddress,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<Option<maka_agent_authority::computer::RoomResource>, ToolError>>
    {
        Box::pin(async move {
            self.current().await?;
            self.owner
                .read_joined_resource(address, context.scope())
                .await
                .map_err(ToolError::Failed)
        })
    }
    fn call(&self) -> &ToolCallContext {
        &self.call
    }

    fn run_owner(&self) -> &RunOwner {
        &self.run_owner
    }
    fn target(&self) -> &AuthorizationObligation {
        &self.target
    }
    fn language(&self) -> maka_agent_facts::language::Language {
        self.owner.native_language
    }
    fn permission_ceiling(&self) -> &Sandbox {
        &self.floor
    }
    fn file_approval_base(&self) -> Option<&Sandbox> {
        None
    }
    fn current(&self) -> BoxFuture<'_, Result<ResolvedConfiguration, ToolError>> {
        Box::pin(async move {
            if self.cancellation.is_cancelled() || self.owner.stop.is_cancelled() {
                return Err(failed("Script check cancelled"));
            }
            let store = self.owner.tool_store(&self.call).map_err(failed)?;
            let session = store
                .get::<StoredSessionConfiguration>()
                .await
                .map_err(failed)?
                .filter(|s| !s.archived)
                .ok_or_else(|| failed("agent_session_unavailable"))?;
            let mut live = resolve_session(session).map_err(failed)?.configuration;
            Owner::apply_native_access(&mut live);
            if live.permission_basis() != self.basis {
                return Err(failed("agent_session_configuration_changed"));
            }
            Ok(live)
        })
    }
    fn bind_original<'a>(
        &'a self,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<RecoveryRef, ToolError>> {
        Box::pin(async move {
            self.current().await?;
            let native = context
                .native_context::<NativeCallContext>()
                .ok_or_else(|| failed("Missing native script call"))?;
            let reference = context
                .operation()
                .ok_or_else(|| failed("Missing script mutation"))?;
            if !std::ptr::addr_eq(native.access(), self as &dyn NativeCallAccess)
                || context
                    .work_custody()
                    .zip(self.call.custody.as_ref())
                    .is_none_or(|(a, b)| !Arc::ptr_eq(a, b))
                || reference.operation
                    != crate::tools::operation_uuid(self.execution(), &self.call.operation_id)
                || context
                    .operation_scope()
                    .is_none_or(|scope| scope.reference() != reference)
                || self.original.get_or_init(|| reference.clone()) != reference
            {
                return Err(failed(
                    "Script mutation differs from its original Host call",
                ));
            }
            Ok(reference.clone())
        })
    }
    fn authorize_session_read<'a>(
        &'a self,
        session_id: &'a str,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<(), ToolError>> {
        Box::pin(async move {
            self.current().await?;
            let owner = &self.owner;
            owner
                .scoped_session(context.scope(), session_id)
                .await
                .map(|_| ())
                .map_err(|e| {
                    ToolError::Failed(crate::owner::session_tools::humanize_agent_error(e))
                })
        })
    }
    fn render_session_resource<'a>(
        &'a self,
        session_id: &'a str,
        through: Option<u64>,
        before: Option<&'a str>,
        context: &'a Context,
    ) -> BoxFuture<'a, Result<maka_agent_authority::computer::RenderedSessionResource, ToolError>>
    {
        Box::pin(async move {
            self.current().await?;
            let owner = &self.owner;
            let (markdown, through) = owner
                .render_session_markdown(session_id, through, before, None, context.scope())
                .await
                .map_err(ToolError::Failed)?;
            Ok(maka_agent_authority::computer::RenderedSessionResource {
                markdown,
                through,
                terminal_run: None,
            })
        })
    }
    fn read_external_history<'a>(
        &'a self,
        _task_id: &'a str,
        _request: &'a maka_agent_facts::read::ReadRequest,
        _budget: usize,
        _context: &'a Context,
    ) -> BoxFuture<'a, Result<maka_agent_facts::read::ReadPage, ToolError>> {
        Box::pin(async {
            Err(ToolError::Failed(
                "External canonical history is unavailable in this session".into(),
            ))
        })
    }
}
