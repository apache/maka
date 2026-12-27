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
use maka_agent_api::{contract::WorkspaceAccess, session::ResolvedConfiguration};
use maka_agent_facts::{
    interaction::{
        Decision, GrantTarget, InteractionOutcome, InteractionRecord, InteractionRequest,
    },
    language::Language,
};
use maka_sandbox::workspace::PermissionBasis;
use sha2::{Digest, Sha256};

pub(super) async fn current(
    owner: &Computer,
    call: &Call,
    tool: &str,
) -> Result<(ResolvedConfiguration, Language), ToolError> {
    if owner.stopping.is_cancelled() || call.scope.cancellation.is_cancelled() {
        return Err(failed("Computer Use cancelled"));
    }
    let configuration = call.authority.current().await?;
    if configuration.permissions.access == WorkspaceAccess::ReadOnly {
        return Err(failed("Explore mode does not allow Computer Use"));
    }
    let enabled = match tool {
        "Desktop" | "Bakadive" => configuration.host_capabilities.desktop,
        "Browser" => configuration.host_capabilities.browser,
        _ => false,
    };
    if !enabled {
        return Err(failed(format!("{tool} is disabled")));
    }
    if configuration
        .tools
        .as_ref()
        .is_some_and(|tools| !tools.iter().any(|name| name == tool))
    {
        return Err(failed(
            "Computer Use tool is outside the current Session ceiling",
        ));
    }
    Ok((configuration, call.authority.language()))
}

pub(super) fn full_access(access: WorkspaceAccess, floor: &maka_sandbox::Sandbox) -> bool {
    access == WorkspaceAccess::DangerFullAccess && matches!(floor, maka_sandbox::Sandbox::Disabled)
}

pub(super) async fn browser_decision(
    owner: &Computer,
    call: &Call,
    basis: PermissionBasis,
    target: &GrantTarget,
) -> Result<Option<Decision>, ToolError> {
    let (configuration, _) = current(owner, call, "Browser").await?;
    if configuration.permission_basis() != basis {
        return Err(failed("Browser permission boundary changed"));
    }
    if full_access(configuration.permissions.access, call.scope.sandbox_floor()) {
        return Ok(Some(Decision::Allow));
    }
    Ok(call
        .authority
        .client_grant(target)
        .await?
        .filter(|grant| grant.basis == Some(basis))
        .map(|_| Decision::Allow))
}

pub(super) async fn granted_target(
    owner: &Computer,
    call: &Call,
    basis: PermissionBasis,
    target: &GrantTarget,
) -> Result<(), ToolError> {
    let (configuration, _) = current(owner, call, "Browser").await?;
    if configuration.permission_basis() != basis {
        return Err(failed("Computer Use permission boundary changed"));
    }
    if full_access(configuration.permissions.access, call.scope.sandbox_floor()) {
        return Ok(());
    }
    let grant = call.authority.client_grant(target).await?;
    if grant.is_none_or(|grant| grant.basis != Some(basis)) {
        return Err(failed(format!(
            "{} Session grant is missing or revoked",
            capability_name(target)
        )));
    }
    Ok(())
}

pub(super) async fn approve_target(
    owner: &Computer,
    call: &Call,
    configuration: &ResolvedConfiguration,
    cancellation: &CancellationToken,
    target: GrantTarget,
) -> Result<(), ToolError> {
    if full_access(configuration.permissions.access, call.scope.sandbox_floor()) {
        return Ok(());
    }
    let authority = call.authority.as_ref();
    if authority
        .client_grant(&target)
        .await?
        .is_some_and(|grant| grant.basis == Some(configuration.permission_basis()))
    {
        return Ok(());
    }
    if !configuration.permissions.request_permissions {
        return Err(failed(format!(
            "Current policy does not allow requesting {} access",
            capability_name(&target)
        )));
    }
    let record = InteractionRecord {
        execution: authority.call().execution.clone(),
        request_id: format!(
            "computer_{}",
            hex::encode(Sha256::digest(
                serde_json::to_vec(&(
                    &authority.call().execution,
                    &authority.call().operation_id,
                    configuration.permission_basis(),
                    &target
                ))
                .expect("Computer approval identity")
            ))
        ),
        created_at: maka_agent_authority::now(),
        request: InteractionRequest::ClientCapability {
            tool_use_id: authority.call().tool_use_id(),
            target: target.clone(),
            basis: Some(configuration.permission_basis()),
        },
        outcome: None,
    };
    let observed = async {
        authority
            .establish(&record)
            .await
            .map_err(|_| "Computer approval publication unavailable")?;
        maka_agent_authority::interaction_wait::wait(authority, &record, cancellation).await
    }
    .await;
    let outcome = match observed {
        Ok(outcome) => outcome,
        Err(error) => {
            match maka_agent_authority::interaction_wait::withdraw(authority, &record).await {
                Ok(Some(outcome)) => outcome,
                Ok(None) => return Err(failed(error)),
                Err(error) => return Err(ToolError::CleanupUnconfirmed(error.into())),
            }
        }
    };
    if cancellation.is_cancelled() {
        return Err(failed("Computer approval cancelled"));
    }
    if !matches!(
        outcome,
        InteractionOutcome::ClientCapabilityDecision {
            decision: Decision::Allow,
            ..
        }
    ) {
        return Err(failed(format!(
            "{} access was not granted",
            capability_name(&target)
        )));
    }
    granted_target(owner, call, configuration.permission_basis(), &target).await
}
fn capability_name(target: &GrantTarget) -> &'static str {
    use maka_agent_facts::interaction::GrantCapability::*;
    match target.capability {
        ComputerAudio => "Computer audio recording",
        Browser => "Browser site",
        BrowserDownload => "Browser file download",
        BrowserUpload => "Browser file upload",
        BrowserHistory => "Browser history",
        _ => "Computer Use",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_sandbox::{Network, Sandbox};

    #[test]
    fn full_access_requires_danger_full_access_and_disabled_sandbox_floor() {
        assert!(full_access(
            WorkspaceAccess::DangerFullAccess,
            &Sandbox::Disabled
        ));
        assert!(!full_access(
            WorkspaceAccess::DangerFullAccess,
            &Sandbox::External {
                network: Network::Denied
            }
        ));
        assert!(!full_access(
            WorkspaceAccess::WorkspaceWrite,
            &Sandbox::Disabled
        ));
        assert!(!full_access(WorkspaceAccess::ReadOnly, &Sandbox::Disabled));
    }
}
