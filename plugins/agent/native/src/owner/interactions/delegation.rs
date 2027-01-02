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
use crate::owner::ResolvedConfiguration;
use maka_agent_authority::computer::{NativeCallAccess, NativeCallContext};
use maka_agent_facts::{
    durable::ExecutionIdentity,
    interaction::{
        Decision, InteractionOutcome, PermissionDecision, PermissionScope, SessionApprovalAnswer,
    },
};
use maka_capabilities::call::{Identity, Scope};
use maka_host_runtime::application::Context;
use maka_plugin_core::operation::RecoveryRef;
use std::sync::Arc;

enum ChildConfirmation {
    Allowed,
    Denied(InteractionAnswer),
    ChildSettled,
    Withdrawn,
}

impl Owner {
    pub(crate) async fn require_interaction_access(
        &self,
        scope: &Scope,
        target: &str,
    ) -> Result<(), String> {
        match self
            .interaction_rejection(scope, target, None, None)
            .await?
        {
            None => Ok(()),
            Some(reason) => Err(format!(
                "Interaction access rejected: {}",
                serde_json::to_string(&reason).expect("interaction rejection")
            )),
        }
    }

    async fn interaction_rejection(
        &self,
        scope: &Scope,
        target: &str,
        request_id: Option<&str>,
        operation: Option<&RecoveryRef>,
    ) -> Result<Option<InteractionRejection>, String> {
        if !self.owns(target) {
            return Ok(Some(InteractionRejection::Unavailable));
        }
        let session = self
            .store
            .get_session::<StoredSessionConfiguration>(target)
            .await
            .map_err(|error| error.to_string())?;
        let Some(session) = session.filter(|session| !session.archived) else {
            return Ok(Some(InteractionRejection::Unavailable));
        };
        if self.settings.baka {
            self.baka.load().await.map_err(|error| error.to_string())?;
        }
        match &scope.identity {
            Identity::Remote { .. } => Ok(None),
            Identity::Native if self.settings.baka => {
                let (Some(request_id), Some(operation)) = (request_id, operation) else {
                    return Ok(Some(InteractionRejection::NotYourChild));
                };
                let authorized = self
                    .configuration
                    .channel_inbox_authorized_respond_operation(
                        self.data_source.deployment,
                        target.to_owned(),
                        request_id.to_owned(),
                        operation.operation,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                if !authorized {
                    return Ok(Some(InteractionRejection::NotYourChild));
                }
                let allowed_target = self.baka.is(target)
                    || session
                        .configuration
                        .parent_session_id
                        .as_deref()
                        .is_some_and(|parent| self.baka.is(parent));
                if allowed_target {
                    Ok(None)
                } else {
                    Ok(Some(InteractionRejection::NotYourChild))
                }
            }
            Identity::Agent { execution, .. }
                if session.configuration.parent_session_id.as_deref()
                    == Some(execution.session_id.as_str())
                    || (self.settings.baka
                        && self.baka.is(&execution.session_id)
                        && target != execution.session_id) =>
            {
                if execution.is_automation() {
                    self.caller_store(scope)?;
                } else {
                    self.access_for_scope(scope).await?;
                }
                Ok(None)
            }
            _ => Ok(Some(InteractionRejection::NotYourChild)),
        }
    }

    async fn is_desktop_only_channel_interaction(
        &self,
        request: &InteractionRequest,
    ) -> Result<bool, String> {
        if crate::owner::channels::is_desktop_only_settings_approval(request) {
            return Ok(true);
        }
        if let InteractionRequest::SessionApproval {
            session_id,
            request_id,
            ..
        } = request
            && let Some(child) = self.find_interaction(session_id, request_id).await?
        {
            return Ok(crate::owner::channels::is_desktop_only_settings_approval(
                &child.request,
            ));
        }
        Ok(false)
    }

    pub async fn respond(
        self: &Arc<Self>,
        input: InteractionRespond,
        operation: &RecoveryRef,
        context: &Context,
    ) -> Result<NativeMutation<InteractionResult>, String> {
        let scope = context.scope();
        let native_access = if scope.identity.agent().is_some() {
            let native = context
                .native_context::<NativeCallContext>()
                .ok_or("agent_native_call_context_missing")?;
            let call = native.access().call();
            if !call.execution.is_automation() {
                let access = self.access_for_scope(scope).await?;
                let target = access
                    .target_for_context(call)
                    .await
                    .map_err(|error| error.to_string())?;
                if native.access().target() != &target
                    || scope.identity.operation_id() != Some(call.operation_id.as_str())
                {
                    return Err("agent_native_call_obligation_mismatch".into());
                }
            }
            native
                .access()
                .bind_original(context)
                .await
                .map_err(|error| error.to_string())?;
            let access: Arc<dyn NativeCallAccess> = match native.as_ref() {
                NativeCallContext::Agent(access) => access.clone(),
                NativeCallContext::Computer(access) => access.clone(),
            };
            Some(access)
        } else {
            None
        };
        let operation = operation.clone();
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                owner
                    .respond_inner(input, &operation, &scope, native_access.as_deref())
                    .await
            })
        })
        .await
    }

    async fn respond_inner(
        &self,
        mut input: InteractionRespond,
        operation: &RecoveryRef,
        scope: &Scope,
        native_access: Option<&dyn NativeCallAccess>,
    ) -> Result<NativeMutation<InteractionResult>, String> {
        if let Some(reason) = self
            .interaction_rejection(
                scope,
                &input.session_id,
                Some(&input.request_id),
                Some(operation),
            )
            .await?
        {
            return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                reason,
            }));
        }
        let Some(record) = self
            .find_interaction(&input.session_id, &input.request_id)
            .await?
        else {
            return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                reason: InteractionRejection::Unavailable,
            }));
        };
        if input.answer.validate_for_request(&record.request).is_err() {
            return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                reason: InteractionRejection::InvalidAnswer,
            }));
        }
        if matches!(scope.identity, Identity::Native)
            && self
                .is_desktop_only_channel_interaction(&record.request)
                .await?
        {
            return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                reason: InteractionRejection::HumanActionRequired,
            }));
        }
        if let Some(execution) = scope.identity.agent() {
            if matches!(record.request, InteractionRequest::SessionApproval { .. })
                || matches!(&record.request, InteractionRequest::ServiceApproval { tool_name, .. } if matches!(tool_name.as_str(), "Desktop" | "Browser"))
            {
                return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                    reason: InteractionRejection::HumanActionRequired,
                }));
            }
            if record.outcome.is_some() {
                return Ok(NativeMutation::Returned(InteractionResult::Recorded {
                    record: Box::new(record),
                }));
            }
            let access = native_access.ok_or("agent_native_call_context_missing")?;
            let parent = access
                .live_configuration()
                .await
                .map_err(|error| error.to_string())?;
            let mut human_denied = false;
            if !self
                .may_approve(&record, &input.answer, &parent, execution, access)
                .await?
            {
                if !parent.permissions.request_permissions
                    && matches!(record.request, InteractionRequest::Permissions { .. })
                {
                    return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                        reason: InteractionRejection::PermissionRequestsDisabled,
                    }));
                }
                if execution.is_automation() {
                    return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                        reason: InteractionRejection::HumanActionRequired,
                    }));
                }
                match self
                    .confirm_child_response(
                        &record,
                        SessionApprovalAnswer::try_from(&input.answer).map_err(str::to_owned)?,
                        &parent,
                        operation,
                        scope,
                        access,
                    )
                    .await?
                {
                    ChildConfirmation::Allowed => {}
                    ChildConfirmation::Denied(answer) => {
                        input.answer = answer;
                        human_denied = true;
                    }
                    ChildConfirmation::Withdrawn => {
                        return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                            reason: InteractionRejection::Unavailable,
                        }));
                    }
                    ChildConfirmation::ChildSettled => {
                        return Ok(NativeMutation::Returned(InteractionResult::Recorded {
                            record: Box::new(
                                self.interaction(&input.session_id, &input.request_id)
                                    .await?,
                            ),
                        }));
                    }
                }
            }
            // Do not hold owner state while waiting for a person. The final SQL
            // transaction also rechecks the caller's Run and permission basis.
            let runs = Arc::new(self.runs.lock().await);
            if runs.closing || scope.cancellation.is_cancelled() {
                return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                    reason: InteractionRejection::Unavailable,
                }));
            }
            let current = access
                .live_configuration()
                .await
                .map_err(|error| error.to_string())?;
            // A committed human denial grants nothing; a permission edit must
            // not discard it. Stop and Run liveness still fence settlement.
            if !human_denied && current.permission_basis() != parent.permission_basis() {
                return Ok(NativeMutation::Returned(InteractionResult::Rejected {
                    reason: InteractionRejection::AuthorizationChanged,
                }));
            }
            let caller = maka_agent_state::CallerFence {
                execution: execution.clone(),
                expected_basis: (!human_denied).then(|| current.permission_basis()),
            };
            return self
                .prepare_response_locked(input, runs, Some(caller))
                .await;
        }
        self.prepare_response(input).await
    }

    async fn may_approve(
        &self,
        record: &InteractionRecord,
        answer: &InteractionAnswer,
        parent: &ResolvedConfiguration,
        execution: &ExecutionIdentity,
        access: &dyn NativeCallAccess,
    ) -> Result<bool, String> {
        match (&record.request, answer) {
            (
                _,
                InteractionAnswer::ServiceApproval {
                    decision: Decision::Deny,
                }
                | InteractionAnswer::ClientCapability {
                    decision: Decision::Deny,
                }
                | InteractionAnswer::Permissions {
                    decision: PermissionDecision::Deny,
                }
                | InteractionAnswer::SystemPermissionCancel {}
                | InteractionAnswer::HumanHandoverCancel {},
            ) => Ok(true),
            (
                InteractionRequest::Permissions { request, .. },
                InteractionAnswer::Permissions {
                    decision:
                        PermissionDecision::Allow {
                            permissions,
                            scope: requested_scope,
                        },
                },
            ) => {
                if execution.is_automation() {
                    let requested = permissions.clone();
                    let floor = access.permission_ceiling().clone();
                    return tokio::task::spawn_blocking(move || {
                        let requested =
                            maka_fs_tools::workspace::permissions::materialize(requested)
                                .map_err(|error| error.to_string())?;
                        floor.permits(&requested).map_err(|error| error.to_string())
                    })
                    .await
                    .map_err(|error| error.to_string())?;
                }
                let grants = self
                    .durable
                    .interactions()
                    .permission_grants(execution, None, &parent.permission_basis(), request.source)
                    .await
                    .map_err(|error| error.to_string())?;
                let workspace = parent.workspace.clone();
                let access = parent.permissions.access;
                let state_root = self
                    .store
                    .owned_root()
                    .map_err(|error| error.to_string())?
                    .canonical_path()
                    .to_owned();
                let requested = permissions.clone();
                let requested_scope = *requested_scope;
                tokio::task::spawn_blocking(move || {
                    let (mut sandbox, ceiling) =
                        maka_workspace_support::sandbox(&workspace, access, &state_root)?;
                    for granted in grants.into_iter().filter(|granted| {
                        granted.scope == maka_agent_facts::interaction::PermissionScope::Session
                            || requested_scope == PermissionScope::Once
                    }) {
                        sandbox = sandbox
                            .with_grant(&granted.permissions, &ceiling)
                            .map_err(|error| error.to_string())?;
                    }
                    let requested = maka_fs_tools::workspace::permissions::materialize(requested)
                        .map_err(|error| error.to_string())?;
                    sandbox
                        .permits(&requested)
                        .map_err(|error| error.to_string())
                })
                .await
                .map_err(|_| "agent_interaction_policy_unavailable".to_owned())?
            }
            (
                InteractionRequest::ServiceApproval {
                    tool_name,
                    method,
                    binding,
                    ..
                },
                InteractionAnswer::ServiceApproval {
                    decision: Decision::Allow,
                },
            ) => {
                let held = self.admitted_tools(&execution.session_id, &parent.tools);
                Ok(held.as_ref().is_none_or(|names| names.contains(tool_name))
                    && self
                        .tool_basis
                        .iter()
                        .any(|tool| tool.permits_approval(tool_name, method, binding)))
            }
            (
                InteractionRequest::ClientCapability { target, .. },
                InteractionAnswer::ClientCapability {
                    decision: Decision::Allow,
                },
            ) => {
                use maka_agent_facts::interaction::GrantCapability;
                match target.capability {
                    GrantCapability::Browser
                    | GrantCapability::BrowserHistory
                    | GrantCapability::BrowserDownload
                    | GrantCapability::BrowserUpload
                        if !parent.allows_tool("Browser") =>
                    {
                        return Ok(false);
                    }
                    GrantCapability::ComputerAudio if !parent.allows_tool("Desktop") => {
                        return Ok(false);
                    }
                    _ => {}
                }
                access.current().await.map_err(|error| error.to_string())?;
                let granted = self
                    .durable
                    .interactions()
                    .client_capability_grant(&execution.session_id, target)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(granted.is_some_and(|grant| grant.basis == Some(parent.permission_basis())))
            }
            (InteractionRequest::Question { .. }, InteractionAnswer::Question { .. })
            | (InteractionRequest::Form { .. }, InteractionAnswer::Form { .. }) => Ok(true),
            _ => Ok(false),
        }
    }

    async fn confirm_child_response(
        &self,
        child: &InteractionRecord,
        answer: SessionApprovalAnswer,
        parent: &ResolvedConfiguration,
        operation: &RecoveryRef,
        scope: &Scope,
        access: &dyn NativeCallAccess,
    ) -> Result<ChildConfirmation, String> {
        let execution = access.execution();
        let operation_id = scope
            .identity
            .operation_id()
            .ok_or("agent_interaction_operation_missing")?;
        let record = InteractionRecord {
            execution: execution.clone(),
            request_id: format!("session_approval_{}", self.operation_id(operation)),
            created_at: now(),
            request: InteractionRequest::SessionApproval {
                tool_use_id: maka_agent_facts::tool_call::tool_use_id(
                    execution.run_id,
                    operation_id,
                ),
                basis: parent.permission_basis(),
                session_id: child.execution.session_id.clone(),
                request_id: child.request_id.clone(),
                answer: answer.clone(),
            },
            outcome: None,
        };
        let publication = access.establish(&record).await;
        let observed = match publication {
            Ok(_) => None,
            Err(failure) => {
                match maka_agent_authority::interaction_wait::withdraw(access, &record).await {
                    Ok(Some(outcome)) => Some(outcome),
                    Ok(None) => return Err(failure),
                    Err(cleanup) => return Err(format!("{failure}; {cleanup}")),
                }
            }
        };
        let child_store = self.durable.interactions();
        let observed = if let Some(outcome) = observed {
            Ok(outcome)
        } else {
            tokio::select! {
            result = maka_agent_authority::interaction_wait::wait(access, &record, &scope.cancellation) => result,
            result = child_answered(&child_store, &child.execution.session_id, &child.request_id) => {
                // The child was answered elsewhere or stopped; withdraw the now
                // obsolete parent prompt instead of leaving a second live decision.
                let cleanup = maka_agent_authority::interaction_wait::withdraw(access, &record).await;
                cleanup.map_err(|_| "agent_interaction_cleanup_unconfirmed")?;
                result.map_err(str::to_owned)?;
                return Ok(ChildConfirmation::ChildSettled);
            }
            }
        };
        let outcome = match observed {
            Ok(outcome) => outcome,
            Err(error) => {
                match maka_agent_authority::interaction_wait::withdraw(access, &record).await {
                    Ok(Some(outcome)) => outcome,
                    Ok(None) => return Err(error.into()),
                    Err(cleanup) => return Err(cleanup.into()),
                }
            }
        };
        match outcome {
            InteractionOutcome::SessionApprovalDecision { decision, .. } => Ok(match decision {
                Decision::Allow => ChildConfirmation::Allowed,
                Decision::Deny => ChildConfirmation::Denied(answer.denied()),
            }),
            InteractionOutcome::Closure { .. } => Ok(ChildConfirmation::Withdrawn),
            _ => Err("agent_interaction_confirmation_invalid".into()),
        }
    }
}

async fn child_answered(
    store: &maka_agent_state::interactions::InteractionsStore,
    session: &str,
    request: &str,
) -> Result<(), &'static str> {
    let mut commits = store
        .subscribe_session(session)
        .map_err(|_| "agent_interaction_store_closed")?;
    loop {
        commits.borrow_and_update();
        let record = store
            .read(session, request)
            .await
            .map_err(|_| "agent_interaction_read_unavailable")?
            .ok_or("agent_interaction_unavailable")?;
        if record.outcome.is_some() {
            return Ok(());
        }
        commits
            .changed()
            .await
            .map_err(|_| "agent_interaction_store_closed")?;
    }
}
