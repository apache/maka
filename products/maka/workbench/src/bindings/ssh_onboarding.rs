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

use super::{Owner, remote_access};
use maka_app_client::{BoxFuture, RootId, RootKind};
use maka_host_runtime::application::host::remote_access::{
    BuiltinServerBindMode, BuiltinServerBlockedReason, BuiltinServerInvite,
    BuiltinServerInviteRequest, BuiltinServerInviteRole, BuiltinServerState,
};
use nsh_core::prelude::*;
use std::time::Duration;
use url::{Host, Url};

#[derive(JsObject)]
#[prop(exact)]
pub struct SshOnboardingInput {
    pub target: String,
    pub copy_model_config: bool,
}

pub struct SshOnboardingServer {
    pub server_url: String,
    pub cert_sha256: Option<String>,
    pub allow_insecure_http: bool,
}

pub type PreparedSshJoin =
    Box<dyn FnOnce(BuiltinServerInvite) -> BoxFuture<'static, Result<RootId, String>> + Send>;

pub trait SshOnboarding: Send + Sync {
    fn prepare(
        &self,
        input: SshOnboardingInput,
        server: SshOnboardingServer,
    ) -> BoxFuture<'_, Result<PreparedSshJoin, String>>;
}

pub(super) async fn connect(owner: &Owner, input: SshOnboardingInput) -> Result<(), String> {
    let provider = owner
        .ssh_onboarding
        .get()
        .ok_or("SSH onboarding is not available in this Workbench.")?;
    let status = remote_access::builtin_status(owner).await?;
    if status.state != BuiltinServerState::Running {
        let reason = status
            .error
            .as_deref()
            .unwrap_or(match status.blocked_reason {
                Some(BuiltinServerBlockedReason::ExternalServer) => {
                    "This Host is joined to an external Maka Server."
                }
                Some(BuiltinServerBlockedReason::InvalidMembership) => {
                    "This Host has invalid Maka Server membership."
                }
                Some(BuiltinServerBlockedReason::CliOverride) => {
                    "This Host was started with a server configuration override."
                }
                None => "The Built-in Maka Server is not running.",
            });
        return Err(format!(
            "{reason} SSH onboarding needs a running Built-in Maka Server. Check Settings → Remote Access."
        ));
    }
    let instance_id = status
        .instance_id
        .as_deref()
        .ok_or("The running Built-in Maka Server did not report an instance ID.")?;
    let server_url = status.server_url.as_deref().ok_or(
        "Set an advertised address for the Built-in Maka Server in Settings → Remote Access.",
    )?;
    let advertised = Url::parse(server_url)
        .map_err(|error| format!("Invalid Built-in Maka Server advertised address: {error}"))?;
    let remote_host = match advertised.host() {
        Some(Host::Domain(host)) => !host.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => !(ip.is_loopback() || ip.is_unspecified()),
        Some(Host::Ipv6(ip)) => !(ip.is_loopback() || ip.is_unspecified()),
        None => false,
    };
    if status.config.bind_mode == BuiltinServerBindMode::LocalOnly || !remote_host {
        return Err("The Built-in Maka Server is only available locally. In Settings → Remote Access, configure a listener and advertised address reachable from the SSH host.".into());
    }
    let server = SshOnboardingServer {
        server_url: server_url.to_owned(),
        cert_sha256: status.cert_sha256.clone(),
        allow_insecure_http: status.config.allow_insecure_http,
    };

    let join = provider.prepare(input, server).await?;
    remote_access::attach_builtin_fleet(owner, &status).await?;
    let invite = remote_access::mint_builtin_invite(
        owner,
        BuiltinServerInviteRequest {
            role: BuiltinServerInviteRole::Host,
            label: None,
            ttl_secs: 60,
            max_uses: 1,
            control: false,
            expected_instance_id: Some(instance_id.to_owned()),
        },
    )
    .await?;
    let joined = join(invite).await?;

    // Enrollment persists before the Host's first heartbeat; even that heartbeat can
    // mark it online before its relay endpoint is accepting connections.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        owner.fleet.refresh_directory().await.map_err(|error| {
            format!(
                "Host {joined} joined Maka Server, but refreshing its directory failed: {error}"
            )
        })?;
        let remote = owner
            .fleet
            .roots()
            .await?
            .into_iter()
            .find(|root| root.kind == RootKind::Remote && root.root_id == joined);
        if remote.as_ref().is_some_and(|root| root.connected) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            let error = remote
                .and_then(|root| root.last_error)
                .unwrap_or_else(|| "No active Maka Server connection.".into());
            return Err(format!(
                "Host {joined} joined Maka Server but is not connected yet. Check its Host service and relay connectivity: {error}"
            ));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
