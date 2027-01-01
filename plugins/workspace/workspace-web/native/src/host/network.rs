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
use futures_util::FutureExt;
use maka_agent_api::contract::WorkspaceAccess;
use maka_agent_authority::computer::NativeCallContext;
use maka_agent_facts::interaction::{PermissionRequest, PermissionSource};
use maka_agent_facts::tools::ToolError;
use maka_capabilities::call::Scope;
use maka_capabilities::http::Error;
use maka_host_runtime::http::{Authority, Worker};
use maka_sandbox::{Destination, Network, Sandbox};
use std::panic::AssertUnwindSafe;

#[derive(Default)]
struct FailureState {
    uncertain: Option<ToolError>,
    permission_error: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct Failure(Arc<std::sync::Mutex<FailureState>>);
impl Failure {
    pub(super) fn observe(&self, error: &ToolError) {
        if matches!(
            error,
            ToolError::OutcomeUnknown(_)
                | ToolError::CleanupUnconfirmed(_)
                | ToolError::Persistence(_)
        ) {
            self.0
                .lock()
                .expect("Web call failure")
                .uncertain
                .get_or_insert_with(|| error.clone());
        }
    }
    pub(super) fn observe_permission_error(&self, message: String) {
        self.0
            .lock()
            .expect("Web call failure")
            .permission_error
            .get_or_insert(message);
    }
    pub(super) fn take_permission_error(&self) -> Option<String> {
        self.0
            .lock()
            .expect("Web call failure")
            .permission_error
            .take()
    }
    /// Every request this plugin sends (fetch, search, probe, key check) is a
    /// query that changes nothing remote. Losing its response (an error page
    /// closed unread, a timeout, a dropped connection) leaves no effect to
    /// reconcile, so the call fails like any other Web error.
    fn observe_http(&self, error: &ToolError) {
        if !matches!(error, ToolError::OutcomeUnknown(_)) {
            self.observe(error);
        }
    }
    pub(super) fn is_uncertain(&self) -> bool {
        self.0.lock().expect("Web call failure").uncertain.is_some()
    }
    pub(super) fn returned(&self, diagnostic: String) -> HandlerError {
        match self.0.lock().expect("Web call failure").uncertain.as_ref() {
            Some(error) => HandlerError::Unknown {
                diagnostic: format!("{diagnostic}; {error}"),
            },
            None => HandlerError::Returned { diagnostic },
        }
    }
}

pub(super) async fn native_call(
    owner: &Web,
    context: &Context,
    failure: &Failure,
    probe: Option<&crate::probe::ProcessProbe>,
) -> Result<Option<Arc<NativeCallContext>>, String> {
    let Some(execution) = context.scope().identity.agent() else {
        return Ok(None);
    };
    let native = match probe {
        Some(probe) => probe.native.clone(),
        None => context
            .native_context::<NativeCallContext>()
            .ok_or("web_requires_native_call")?,
    };
    let access = native.access();
    let call = access.call();
    let custody = context.work_custody().ok_or("web_work_custody_missing")?;
    if execution != &call.execution
        || context.scope().identity.operation_id() != Some(call.operation_id.as_str())
        || call
            .custody
            .as_ref()
            .is_none_or(|original| !Arc::ptr_eq(original, custody))
    {
        return Err("web_native_call_mismatch".into());
    }
    owner
        .log
        .session_for_work(custody.as_ref(), &call.execution.session_id)
        .map_err(message)?;
    if probe.is_none() && context.operation().is_some() {
        access.bind_original(context).await.map_err(|error| {
            failure.observe(&error);
            message(error)
        })?;
    }
    access.current().await.map_err(|error| {
        failure.observe(&error);
        message(error)
    })?;
    Ok(Some(native))
}

#[derive(Clone)]
pub(super) enum Purpose {
    Fetch { basis: Basis },
    Search { basis: Basis, key: Option<String> },
    Health,
}
#[derive(Clone)]
pub(super) struct Access {
    owner: Arc<Web>,
    native: Arc<NativeCallContext>,
    caller: Scope,
    purpose: Purpose,
    failure: Failure,
}
impl Access {
    pub fn new(
        owner: Arc<Web>,
        scope: &Scope,
        native: Arc<NativeCallContext>,
        purpose: Purpose,
        failure: Failure,
    ) -> Result<Self, String> {
        Ok(Self {
            owner,
            native,
            caller: scope.clone(),
            purpose,
            failure,
        })
    }
    pub fn health(
        owner: Arc<Web>,
        scope: &Scope,
        native: Arc<NativeCallContext>,
        failure: Failure,
    ) -> Result<Self, String> {
        Self::new(owner, scope, native, Purpose::Health, failure)
    }
    async fn current(&self, call: &Scope, destination: &Destination) -> Result<bool, Error> {
        let _lease = self.admit(call)?;
        let available = match &self.purpose {
            Purpose::Fetch { basis } => self.owner.fetch_is_current(basis).await,
            Purpose::Search { basis, key } => self
                .owner
                .repository
                .search_is_current(basis, key.as_deref())
                .await
                .map_err(message),
            Purpose::Health => Ok(true),
        }
        .map_err(Error::Failed)?;
        if !available {
            return Err(Error::Denied);
        }
        let configuration = self.native.access().current().await.map_err(|error| {
            self.failure.observe(&error);
            Error::Denied
        })?;
        let workspace = configuration.workspace.clone();
        let access = configuration.permissions.access;
        let held = self.native.access().permission_ceiling().clone();
        let ceiling = self.owner.network.clone();
        let floor = self
            .caller
            .sandbox_floor()
            .intersect(call.sandbox_floor())
            .map_err(|_| Error::Denied)?;
        let destination_copy = destination.clone();
        let decision = tokio::task::spawn_blocking(move || {
            resolve_workspace_network(
                &workspace,
                access,
                &held,
                &floor,
                &ceiling,
                &destination_copy,
            )
        })
        .await
        .map_err(|_| Error::Denied)??;
        match decision {
            WorkspaceNetworkDecision::Denied => return Err(Error::Denied),
            WorkspaceNetworkDecision::Allowed => return Ok(true),
            WorkspaceNetworkDecision::RequiresGrant => {}
        }
        let grants = self
            .native
            .access()
            .permission_grants(
                self.native.access().target(),
                &configuration.permission_basis(),
                PermissionSource::Web,
            )
            .await
            .map_err(|error| {
                self.failure.observe(&error);
                Error::Failed(error.to_string())
            })?;
        Ok(grants
            .iter()
            .any(|grant| grant.permissions.network.allows(destination)))
    }
    async fn authorize(
        &self,
        call: &Scope,
        destination: &Destination,
        origin: String,
    ) -> Result<maka_network::Policy, Error> {
        if !self.current(call, destination).await? {
            let cancellation = call.cancellation.child_token();
            let request = maka_agent_authority::permissions::request(
                self.native.access(),
                PermissionRequest {
                    reason: match self.purpose {
                        Purpose::Health => format!("Allow health check access to {origin}"),
                        Purpose::Fetch { .. } | Purpose::Search { .. } => {
                            format!("Allow Web access to {origin}")
                        }
                    },
                    command: None,
                    permissions: maka_sandbox::grant::Permissions {
                        filesystem: Vec::new(),
                        network: Network::destination(destination.clone()),
                    },
                    source: PermissionSource::Web,
                },
                self.native.access().target(),
                &cancellation,
            );
            tokio::pin!(request);
            let result = tokio::select! {
                result = &mut request => result,
                _ = self.owner.stopping.cancelled() => { cancellation.cancel(); request.await },
            };
            result.map_err(|error| {
                self.failure.observe(&error);
                match error {
                    ToolError::CleanupUnconfirmed(_) => Error::CleanupUnconfirmed,
                    ToolError::Failed(reason) => {
                        self.failure.observe_permission_error(reason);
                        Error::Denied
                    }
                    _ => Error::Denied,
                }
            })?;
        }
        self.check(call, destination).await?;
        let network = self
            .owner
            .configuration
            .network_configuration()
            .await
            .map_err(|e| Error::Failed(e.to_string()))?;
        maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
            .await
            .map_err(|e| Error::Failed(e.to_string()))
    }
}
impl Authority for Access {
    fn admit(&self, call: &Scope) -> Result<Box<dyn Send>, Error> {
        if self.owner.stopping.is_cancelled()
            || self.caller.cancellation.is_cancelled()
            || call.cancellation.is_cancelled()
            || call.identity != self.caller.identity
            || match (call.work_custody(), self.caller.work_custody()) {
                (Some(actual), Some(original)) => !Arc::ptr_eq(actual, original),
                (None, None) => false,
                _ => true,
            }
        {
            return Err(Error::Denied);
        }
        Ok(Box::new(()))
    }
    fn policy<'a>(
        &'a self,
        call: &'a Scope,
        destination: &'a Destination,
        origin: String,
    ) -> BoxFuture<'a, Result<maka_network::Policy, Error>> {
        let owner = self.clone();
        let call = call.clone();
        let destination = destination.clone();
        Box::pin(async move {
            // Permission publication/withdrawal outlives a dropped Fetch deadline.
            let mut ticket = call.resources.reserve().map_err(|_| Error::Denied)?;
            let mut owned = owner.owner.resources.reserve().map_err(|_| Error::Denied)?;
            tokio::spawn(async move {
                ticket.start();
                owned.start();
                let result = owner.authorize(&call, &destination, origin).await;
                let cleanup = if matches!(result, Err(Error::CleanupUnconfirmed)) {
                    owner.owner.stopping.cancel();
                    owner.failure.observe(&ToolError::CleanupUnconfirmed(
                        "Web permission cleanup unconfirmed".into(),
                    ));
                    Err("Web permission cleanup unconfirmed".into())
                } else {
                    Ok(())
                };
                ticket.complete(cleanup.clone());
                owned.complete(cleanup);
                result
            })
            .await
            .map_err(|_| Error::CleanupUnconfirmed)?
        })
    }
    fn check<'a>(
        &'a self,
        call: &'a Scope,
        destination: &'a Destination,
    ) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            if self.current(call, destination).await? {
                Ok(())
            } else {
                Err(Error::Denied)
            }
        })
    }
    fn record(
        &self,
        call: Scope,
        _operation: maka_event_log::effects::Operation,
        destination: Destination,
        effect: BoxFuture<'static, Result<Value, ToolError>>,
    ) -> BoxFuture<'static, Result<Value, ToolError>> {
        let owner = self.clone();
        Box::pin(async move {
            owner
                .check(&call, &destination)
                .await
                .map_err(|e| ToolError::Failed(e.to_string()))?;
            let result = effect.await;
            if let Err(error) = &result {
                owner.failure.observe_http(error);
            }
            if matches!(
                result,
                Err(ToolError::Persistence(_) | ToolError::CleanupUnconfirmed(_))
            ) {
                owner.owner.stopping.cancel();
            }
            result
        })
    }
    fn spawn(&self, worker: Worker) -> Result<(), Error> {
        spawn(&self.owner, worker)
    }
}
fn spawn(owner: &Web, worker: Worker) -> Result<(), Error> {
    if owner.stopping.is_cancelled() {
        return Err(Error::Denied);
    }
    let mut ticket = owner.resources.reserve().map_err(|_| Error::Denied)?;
    let stopping = owner.stopping.clone();
    tokio::spawn(async move {
        ticket.start();
        let result = AssertUnwindSafe(worker(stopping.child_token()))
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err("Web HTTP worker panicked".into()));
        if result.is_err() {
            stopping.cancel();
        }
        ticket.complete(result);
    });
    Ok(())
}

/// Explicit credential checks belong to their admitted application operation.
/// They cannot borrow a Session's Agent tool grants.
#[derive(Clone)]
pub(super) struct CredentialCheck {
    pub owner: Arc<Web>,
    pub caller: Scope,
    pub basis: Basis,
    pub key: Option<String>,
    pub destination: Destination,
    pub failure: Failure,
}
impl Authority for CredentialCheck {
    fn admit(&self, call: &Scope) -> Result<Box<dyn Send>, Error> {
        if self.owner.stopping.is_cancelled()
            || self.caller.cancellation.is_cancelled()
            || call.cancellation.is_cancelled()
            || call.identity != self.caller.identity
            || match (call.work_custody(), self.caller.work_custody()) {
                (Some(actual), Some(original)) => !Arc::ptr_eq(actual, original),
                (None, None) => false,
                _ => true,
            }
        {
            return Err(Error::Denied);
        }
        Ok(Box::new(()))
    }
    fn policy<'a>(
        &'a self,
        call: &'a Scope,
        destination: &'a Destination,
        _origin: String,
    ) -> BoxFuture<'a, Result<maka_network::Policy, Error>> {
        Box::pin(async move {
            self.check(call, destination).await?;
            let network = self
                .owner
                .configuration
                .network_configuration()
                .await
                .map_err(|e| Error::Failed(e.to_string()))?;
            maka_network::Policy::from_host_settings(&network.proxy, network.password.as_deref())
                .await
                .map_err(|e| Error::Failed(e.to_string()))
        })
    }
    fn check<'a>(
        &'a self,
        call: &'a Scope,
        destination: &'a Destination,
    ) -> BoxFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            let _lease = self.admit(call)?;
            if *destination != self.destination
                || !self.owner.network.allows(destination)
                || !floor_network(call.sandbox_floor()).allows(destination)
                || !floor_network(self.caller.sandbox_floor()).allows(destination)
            {
                return Err(Error::Denied);
            }
            if !self
                .owner
                .repository
                .search_is_current(&self.basis, self.key.as_deref())
                .await
                .map_err(|error| Error::Failed(error.to_string()))?
            {
                return Err(Error::Denied);
            }
            Ok(())
        })
    }
    fn record(
        &self,
        call: Scope,
        _operation: maka_event_log::effects::Operation,
        destination: Destination,
        effect: BoxFuture<'static, Result<Value, ToolError>>,
    ) -> BoxFuture<'static, Result<Value, ToolError>> {
        let authority = self.clone();
        Box::pin(async move {
            authority
                .check(&call, &destination)
                .await
                .map_err(|e| ToolError::Failed(e.to_string()))?;
            // The actual checkKey operation was durably recorded before dispatch.
            // The shared worker owns socket settlement, even after observer loss.
            let result = effect.await;
            if let Err(error) = &result {
                authority.failure.observe_http(error);
            }
            result
        })
    }
    fn spawn(&self, worker: Worker) -> Result<(), Error> {
        spawn(&self.owner, worker)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceNetworkDecision {
    Denied,
    RequiresGrant,
    Allowed,
}

fn resolve_workspace_network(
    workspace: &maka_agent_api::contract::Workspace,
    access: WorkspaceAccess,
    held: &Sandbox,
    floor: &Sandbox,
    ceiling: &Network,
    destination: &Destination,
) -> Result<WorkspaceNetworkDecision, Error> {
    let requested = std::path::PathBuf::from(&workspace.path);
    let (path, _directory, identity) =
        maka_fs_tools::directory::capture_directory(&requested).map_err(|_| Error::Denied)?;
    if maka_fs_tools::workspace::project::host_path(&path).map_err(|_| Error::Denied)?
        != workspace.path
    {
        return Err(Error::Denied);
    }
    if let Some(binding) = &workspace.worktree
        && binding.directory() != requested.as_path()
    {
        return Err(Error::Denied);
    }
    // `capture_directory` returns a canonical path (`\\?\...` on Windows); project
    // it to policy spelling before compiling sandbox rules, while keeping `path`
    // for the identity-checked reopen below.
    let policy_root = maka_sandbox::policy_path_from_resolved(&path).map_err(|_| Error::Denied)?;
    let mode = match access {
        WorkspaceAccess::ReadOnly => maka_sandbox::Mode::ReadOnly,
        WorkspaceAccess::WorkspaceWrite => maka_sandbox::Mode::WorkspaceWrite,
        WorkspaceAccess::DangerFullAccess => maka_sandbox::Mode::DangerFullAccess,
    };
    let (base, policy) = maka_fs_tools::workspace::permissions::resolve(mode, &policy_root)
        .map_err(|_| Error::Denied)?;
    maka_fs_tools::directory::open(&path, &identity).map_err(|_| Error::Denied)?;
    let ceiling_network = ceiling.intersect(
        policy
            .intersect(floor)
            .map_err(|_| Error::Denied)?
            .network(),
    );
    if !ceiling_network.allows(destination) {
        return Ok(WorkspaceNetworkDecision::Denied);
    }
    let effective = base
        .intersect(held)
        .map_err(|_| Error::Denied)?
        .intersect(floor)
        .map_err(|_| Error::Denied)?;
    if ceiling.intersect(effective.network()).allows(destination) {
        return Ok(WorkspaceNetworkDecision::Allowed);
    }
    Ok(WorkspaceNetworkDecision::RequiresGrant)
}

fn floor_network(floor: &Sandbox) -> Network {
    floor.network().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_sandbox::filesystem::{Access as FsAccess, Policy};

    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_workspace(name: &str) -> (TempDir, maka_agent_api::contract::Workspace) {
        let dir = std::env::temp_dir().join(format!("maka-web-net-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let guard = TempDir(dir);
        let (canonical, _, _) = maka_fs_tools::directory::capture_directory(&guard.0).unwrap();
        let host_path = maka_fs_tools::workspace::project::host_path(&canonical).unwrap();
        let workspace = maka_agent_api::contract::Workspace {
            path: host_path.to_owned(),
            worktree: None,
            project_id: None,
        };
        (guard, workspace)
    }

    #[test]
    fn resolve_workspace_network_follows_sandbox_network_policy() {
        let (_guard, workspace) = temp_workspace("policy");
        let destination = Destination::new("example.com", 443).unwrap();
        let ro_held = Sandbox::Managed {
            filesystem: Policy::uniform(FsAccess::Read),
            network: Network::Denied,
        };
        let ro_floor = Sandbox::Managed {
            filesystem: Policy::uniform(FsAccess::Read),
            network: Network::Allowed,
        };
        let ww_sandbox = Sandbox::Managed {
            filesystem: Policy::uniform(FsAccess::Read),
            network: Network::Allowed,
        };

        assert_eq!(
            resolve_workspace_network(
                &workspace,
                WorkspaceAccess::DangerFullAccess,
                &Sandbox::Disabled,
                &Sandbox::Disabled,
                &Network::Allowed,
                &destination,
            )
            .unwrap(),
            WorkspaceNetworkDecision::Allowed
        );
        assert_eq!(
            resolve_workspace_network(
                &workspace,
                WorkspaceAccess::WorkspaceWrite,
                &ww_sandbox,
                &ww_sandbox,
                &Network::Allowed,
                &destination,
            )
            .unwrap(),
            WorkspaceNetworkDecision::Allowed
        );
        assert_eq!(
            resolve_workspace_network(
                &workspace,
                WorkspaceAccess::ReadOnly,
                &ro_held,
                &ro_floor,
                &Network::Allowed,
                &destination,
            )
            .unwrap(),
            WorkspaceNetworkDecision::RequiresGrant
        );
        assert_eq!(
            resolve_workspace_network(
                &workspace,
                WorkspaceAccess::WorkspaceWrite,
                &ro_held,
                &ro_floor,
                &Network::Allowed,
                &destination,
            )
            .unwrap(),
            WorkspaceNetworkDecision::RequiresGrant
        );
        assert_eq!(
            resolve_workspace_network(
                &workspace,
                WorkspaceAccess::DangerFullAccess,
                &ro_held,
                &ro_floor,
                &Network::Allowed,
                &destination,
            )
            .unwrap(),
            WorkspaceNetworkDecision::RequiresGrant
        );
        assert_eq!(
            resolve_workspace_network(
                &workspace,
                WorkspaceAccess::WorkspaceWrite,
                &ww_sandbox,
                &ro_held,
                &Network::Allowed,
                &destination,
            )
            .unwrap(),
            WorkspaceNetworkDecision::Denied
        );
        assert_eq!(
            resolve_workspace_network(
                &workspace,
                WorkspaceAccess::WorkspaceWrite,
                &ww_sandbox,
                &ww_sandbox,
                &Network::Denied,
                &destination,
            )
            .unwrap(),
            WorkspaceNetworkDecision::Denied
        );
    }
}
