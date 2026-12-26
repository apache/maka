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

//! Explicit user terminal operations on the original Processes resource owner.
mod controller;
mod display;
mod launch;
mod output;
use super::{
    NativeCallContext, Processes, ResolvedConfiguration, cancelled, failed, persistence,
    worker_error,
};
pub(super) use controller::Lease;
use futures_util::future::BoxFuture;
use maka_agent_facts::tools::ToolError;
use maka_event_log::sessions::SessionRecord;
use maka_host_runtime::shell::request::parse_ref;
use maka_host_runtime::{
    application::{Context, Handler, HandlerError, HandlerResult, HandlerValue},
    shell::ShellError,
};
use maka_plugin_core::shell_run::{ShellObservation, ShellVisibility};
use maka_workspace_api::terminal::*;
use serde_json::Value;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

// Terminal delivery work batches continue until all output has been delivered.
// This is not a Host item contract or a limit on the total retained output.
const DELIVERY_CHUNK_BYTES: usize = 64 * 1024;

pub(super) struct Service(pub(super) Arc<Processes>);
impl Handler for Service {
    fn call(
        &self,
        name: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let owner = self.0.clone();
        let result = async move {
            if matches!(name.as_str(), "start" | "stop" | "control" | "release")
                && context.operation().is_none()
            {
                return Err("terminal_mutation_required".into());
            }
            let _native_call = if context.native_context::<NativeCallContext>().is_some() {
                Some(
                    owner
                        .native_call(&context, context.operation().is_some())
                        .await
                        .map_err(|error| error.to_string())?,
                )
            } else {
                if context.scope().identity.agent().is_some() {
                    return Err(
                        "Agent terminal call requires its original native capability".into(),
                    );
                }
                None
            };
            let mut ticket = context
                .scope()
                .resources
                .reserve()
                .map_err(|e| e.to_string())?;
            ticket.start();
            let result = owner.terminal_call(&name, input, &context).await;
            let cleanup = match &result {
                Err(ToolError::CleanupUnconfirmed(message)) => {
                    owner.drain.cancel();
                    Err(message.clone())
                }
                _ => Ok(()),
            };
            ticket.complete(cleanup);
            match result {
                Ok(value) => Ok(value),
                Err(ToolError::Failed(message) | ToolError::Io { message, .. }) => {
                    serde_json::to_value(Outcome::<Value>::Failed { message })
                        .map_err(|e| e.to_string())
                }
                Err(error) => Err(error.to_string()),
            }
        };
        Box::pin(async move {
            let result: std::result::Result<Value, String> = result.await;
            result.map(HandlerValue::Json).map_err(HandlerError::from)
        })
    }
}
impl Processes {
    async fn terminal_call(
        &self,
        name: &str,
        value: Value,
        context: &Context,
    ) -> Result<Value, ToolError> {
        cancelled(&context.scope().cancellation)?;
        match name {
            "list" | "watchList" => {
                self.terminal_list(decode(value)?, name == "watchList", context)
                    .await
            }
            "read" | "watch" => {
                self.terminal_read(decode(value)?, name == "watch", context)
                    .await
            }
            "readDisplay" => self.terminal_display(decode(value)?, context).await,
            "readOutput" | "watchOutput" => {
                self.terminal_output(decode(value)?, name == "watchOutput", context)
                    .await
            }
            "start" => self
                .terminal_start(decode(value)?, context)
                .await
                .and_then(completed),
            "stop" => self
                .terminal_stop(decode(value)?, context)
                .await
                .and_then(completed),
            "acquire" => self.terminal_acquire(decode(value)?, context).await,
            "control" => self
                .terminal_control(decode(value)?, context)
                .await
                .and_then(completed),
            "release" => self
                .terminal_release(decode(value)?, context)
                .await
                .and_then(completed),
            _ => Err(failed("Terminal method unavailable")),
        }
    }
    async fn terminal_store(
        &self,
        id: &str,
        context: &Context,
    ) -> Result<maka_event_log::SessionStore, ToolError> {
        if let Some(custody) = context.work_custody() {
            return self
                .store
                .session_for_work(custody.as_ref(), id)
                .map_err(persistence);
        }
        self.store.session(id).await.map_err(|error| match error {
            maka_event_log::StoreError::SessionNotFound => failed("Terminal Session not found"),
            error => persistence(error),
        })
    }
    async fn terminal_session(
        &self,
        id: &str,
        active: bool,
        context: &Context,
    ) -> Result<SessionRecord<ResolvedConfiguration>, ToolError> {
        let prefix = self
            .session_prefix
            .as_deref()
            .ok_or_else(|| failed("Terminal Session owner is not configured"))?;
        if !id.strip_prefix(prefix).is_some_and(|tail| {
            tail.len() == 32
                && tail
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(failed("Terminal Session not found in configured owner"));
        }
        let record = self
            .terminal_store(id, context)
            .await?
            .get::<maka_agent_api::session::StoredSessionConfiguration>()
            .await
            .map_err(persistence)?
            .ok_or_else(|| failed("Terminal Session not found"))?;
        let record =
            maka_agent_authority::permissions::resolve_session(record).map_err(persistence)?;
        if active && record.archived {
            return Err(failed("Session is archived"));
        }
        if let Some(capsule) = context.native_context::<NativeCallContext>() {
            let access = capsule.access();
            if access.call().execution.session_id != id {
                return Err(failed("Terminal capability belongs to another Session"));
            }
            let current = access.current().await?;
            if current.permission_basis() != record.configuration.permission_basis()
                || current.workspace != record.configuration.workspace
            {
                return Err(failed(
                    "Terminal permissions changed from the actual native call",
                ));
            }
            return Ok(record.map_configuration(|_| current));
        }
        Ok(record)
    }
    async fn terminal_record(
        &self,
        target: &Target,
        context: &Context,
    ) -> Result<ShellObservation, ToolError> {
        self.terminal_session(&target.session_id, false, context)
            .await?;
        let id = self.terminal_id(target)?;
        let is_agent = context.native_context::<NativeCallContext>().is_some();
        let observation: ShellObservation = if let Some(Ok(live)) = self
            .resources
            .get(&target.session_id, id)
            .and_then(|handle| handle.latest())
            && live.state.active()
        {
            // The worker owns active mutations and already carries its committed
            // row. Avoid decoding a full durable display for each live preview.
            (*live).clone()
        } else {
            let record = self
                .terminal_store(&target.session_id, context)
                .await?
                .read_shell_run(&target.session_id, id)
                .await
                .map_err(persistence)?
                .ok_or_else(|| {
                    failed("Terminal resource not found in this Session and provider")
                })?;
            if let Some(update) = self
                .resources
                .get(&target.session_id, id)
                .and_then(|handle| handle.latest())
            {
                super::control::prefer_live(record, update)?
            } else {
                record.into()
            }
        };
        if is_agent && observation.record.visibility != ShellVisibility::Model {
            return Err(failed(
                "Terminal resource not found in this Session and provider",
            ));
        }
        if !matches_human_only(observation.record.visibility, target.human_only) {
            return Err(failed(
                "Terminal resource not found in this visibility scope",
            ));
        }
        Ok(observation)
    }
    fn terminal_id<'a>(&self, target: &'a Target) -> Result<&'a str, ToolError> {
        parse_ref(&target.reference)
            .filter(|id| id.starts_with(&self.prefix))
            .ok_or_else(|| failed("Terminal resource not found in this provider"))
    }
    async fn terminal_list(
        &self,
        input: List,
        watch: bool,
        context: &Context,
    ) -> Result<Value, ToolError> {
        if input.offset > MAX_SEQUENCE {
            return Err(failed("Invalid terminal page offset"));
        }
        let store = self.terminal_store(&input.session_id, context).await?;
        let mut changes = store.subscribe_commits().map_err(persistence)?;
        let mut previous = None;
        loop {
            self.terminal_session(&input.session_id, false, context)
                .await?;
            let is_agent = context.native_context::<NativeCallContext>().is_some();
            let visibility_filter = required_visibility_for_list(is_agent, input.human_only);
            let page = store
                .query_shell_catalog(
                    &input.session_id,
                    &self.prefix,
                    input.offset,
                    visibility_filter,
                )
                .await
                .map_err(persistence)?;
            let revision = page.revision.clone();
            let value = completed(Page {
                resources: page
                    .resources
                    .into_iter()
                    .map(maka_presentation::shell::local_metadata)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(persistence)?,
                revision: page.revision,
                total: page.total,
                next_offset: page.next_offset,
            })?;
            if !watch {
                return Ok(value);
            }
            if previous.as_ref() != Some(&revision) {
                context.emit(value.clone()).await.map_err(failed)?;
                previous = Some(revision);
            }
            tokio::select! { biased;
                _ = context.scope().cancellation.cancelled() => return Ok(value),
                _ = self.drain.cancelled() => return Ok(value),
                change = changes.changed() => {
                    change.map_err(|_| failed("Terminal resource observation closed"))?;
                }
            }
        }
    }
    async fn terminal_read(
        &self,
        target: Target,
        watch: bool,
        context: &Context,
    ) -> Result<Value, ToolError> {
        let store = self.terminal_store(&target.session_id, context).await?;
        let mut changes = store.subscribe_commits().map_err(persistence)?;
        let id = self.terminal_id(&target)?.to_owned();
        // Subscribe before reading either durable state or the original live cut.
        let mut handle = self.resources.get(&target.session_id, &id);
        let mut previous = None;
        loop {
            let record = self.terminal_record(&target, context).await?;
            if watch && handle.is_none() && record.state.active() {
                handle = self.resources.get(&target.session_id, &id);
                if handle.is_some() {
                    continue;
                }
            }
            let value = completed(snapshot(record)?)?;
            if !watch {
                return Ok(value);
            }
            if previous.as_ref() != Some(&value) {
                context.emit(value.clone()).await.map_err(failed)?;
                previous = Some(value.clone());
            }
            tokio::select! { biased;
                _ = context.scope().cancellation.cancelled() => return Ok(value),
                _ = self.drain.cancelled() => return Ok(value),
                update = async { handle.as_mut().expect("live handle").changed().await }, if handle.is_some() => {
                    if let Err(error) = update {
                        // A committed final cut followed by normal sender closure is
                        // not a worker failure. Stop polling that closed receiver.
                        let settled = handle.as_ref().and_then(|handle| handle.latest())
                            .is_some_and(|update| update.is_ok_and(|record| !record.state.active()));
                        if !settled { return Err(worker_error(error)); }
                        handle = None;
                    }
                }
                change = changes.changed() => {
                    change.map_err(|_| failed("Terminal resource observation closed"))?;
                }
            }
        }
    }
    async fn terminal_stop(&self, target: Target, context: &Context) -> Result<Stopped, ToolError> {
        let mut record = self.terminal_record(&target, context).await?;
        cancelled(&context.scope().cancellation)?;
        let applied = if let Some(mut handle) = self.resources.get(&target.session_id, &record.id) {
            let receipt = handle.stop_and_wait().await.map_err(worker_error)?;
            record = (*handle.drained().await.map_err(worker_error)?).clone();
            receipt.applied
        } else {
            if record.state.active() {
                record = self.terminal_record(&target, context).await?;
                if record.state.active() {
                    return Err(ToolError::CleanupUnconfirmed(
                        "Active terminal has no native owner".into(),
                    ));
                }
            }
            false
        };
        Ok(Stopped {
            applied,
            resource: snapshot(record)?,
        })
    }
}
fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ToolError> {
    serde_json::from_value(value).map_err(failed)
}
fn snapshot(record: ShellObservation) -> Result<ResourceUpdate, ToolError> {
    maka_presentation::shell::local_observation(record).map_err(persistence)
}

pub(super) fn completed(
    value: impl serde::Serialize,
) -> Result<Value, maka_agent_facts::tools::ToolError> {
    serde_json::to_value(Outcome::Completed { value }).map_err(persistence)
}

pub(super) fn required_visibility_for_list(
    is_agent: bool,
    human_only: Option<bool>,
) -> Option<ShellVisibility> {
    if is_agent {
        return Some(ShellVisibility::Model);
    }
    match human_only {
        Some(true) => Some(ShellVisibility::User),
        Some(false) => Some(ShellVisibility::Model),
        None => None,
    }
}

pub(super) fn matches_human_only(visibility: ShellVisibility, human_only: Option<bool>) -> bool {
    match human_only {
        Some(true) => visibility == ShellVisibility::User,
        Some(false) => visibility == ShellVisibility::Model,
        None => true,
    }
}

#[cfg(test)]
mod visibility_filter_tests {
    use super::*;
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use maka_plugin_core::shell_run::{ShellOutput, ShellPermissions, ShellRun, ShellState};
    use maka_plugin_core::terminal::{TerminalSize, display::Display};
    use maka_sandbox::{
        Sandbox,
        workspace::{BindingStamp, PermissionBasis},
    };
    use std::path::PathBuf;
    use std::sync::Arc;

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_pty(
        session_id: &str,
        id: &str,
        visibility: ShellVisibility,
        basis: PermissionBasis,
        cwd: &str,
    ) -> ShellRun {
        let size = TerminalSize::new(80, 24).expect("terminal size");
        ShellRun {
            id: id.to_owned(),
            session_id: session_id.to_owned(),
            source_work_id: None,
            correlation: serde_json::json!({ "operationId": "op-test" }),
            visibility,
            permissions: ShellPermissions {
                basis,
                sandbox: Sandbox::Disabled,
            },
            cwd: cwd.to_owned(),
            command: "/bin/zsh".to_owned(),
            started_at: 1,
            updated_at: 1,
            timeout_ms: None,
            revision: 1,
            state: ShellState::Starting,
            output: ShellOutput::Pty {
                screen: Arc::new(Display::new(size)),
            },
        }
    }

    #[test]
    fn matches_human_only_segregates_user_and_model_visibilities() {
        assert!(matches_human_only(ShellVisibility::User, Some(true)));
        assert!(!matches_human_only(ShellVisibility::Model, Some(true)));
        assert!(matches_human_only(ShellVisibility::Model, Some(false)));
        assert!(!matches_human_only(ShellVisibility::User, Some(false)));
        assert!(matches_human_only(ShellVisibility::User, None));
        assert!(matches_human_only(ShellVisibility::Model, None));

        assert_eq!(
            required_visibility_for_list(true, None),
            Some(ShellVisibility::Model)
        );
        assert_eq!(
            required_visibility_for_list(true, Some(true)),
            Some(ShellVisibility::Model)
        );
        assert_eq!(
            required_visibility_for_list(false, Some(true)),
            Some(ShellVisibility::User)
        );
        assert_eq!(
            required_visibility_for_list(false, Some(false)),
            Some(ShellVisibility::Model)
        );
        assert_eq!(required_visibility_for_list(false, None), None);
    }

    #[tokio::test]
    async fn agent_terminal_list_total_and_revision_exclude_hidden_user_terminals() {
        let root_dir =
            TempDir(std::env::temp_dir().join(format!("maka-term-list-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(&root_dir.0).expect("temp root dir");
        let namespaces = RootNamespaces::for_current_account().expect("root namespaces");
        let owner = Arc::new(RootOwner::create(&root_dir.0, &namespaces).expect("open test root"));
        let store = Arc::new(
            RootStore::open(owner, ROOT_MIGRATIONS)
                .await
                .expect("open test root store"),
        );
        let cwd = root_dir.0.to_string_lossy().into_owned();
        let binding = store
            .attach_workspace("test-scope", &serde_json::json!({ "path": cwd }))
            .await
            .expect("attach workspace");
        let basis = PermissionBasis {
            boundary_revision: 0,
            binding: BindingStamp {
                id: binding.id,
                permission_epoch: binding.permission_epoch_at_attach,
            },
        };
        let session_id = "sess-terminal-list-sidechannel";
        let session_store = store
            .create_session(
                session_id,
                "fp-test",
                &serde_json::json!({ "workspace": binding, "boundary_revision": 0 }),
                1,
            )
            .await
            .expect("create session");
        let prefix = "proc_";

        session_store
            .create_shell_run(sample_pty(
                session_id,
                "proc_model-1",
                ShellVisibility::Model,
                basis.clone(),
                &cwd,
            ))
            .await
            .expect("persist model pty");

        let baseline_agent = session_store
            .query_shell_catalog(
                session_id,
                prefix,
                0,
                required_visibility_for_list(true, None),
            )
            .await
            .expect("baseline agent catalog");
        assert_eq!(baseline_agent.total, 1);
        assert_eq!(baseline_agent.resources.len(), 1);
        assert_eq!(baseline_agent.next_offset, None);

        session_store
            .create_shell_run(sample_pty(
                session_id,
                "proc_user-1",
                ShellVisibility::User,
                basis.clone(),
                &cwd,
            ))
            .await
            .expect("persist user pty 1");
        session_store
            .create_shell_run(sample_pty(
                session_id,
                "proc_user-2",
                ShellVisibility::User,
                basis,
                &cwd,
            ))
            .await
            .expect("persist user pty 2");

        for requested_human_only in [None, Some(true), Some(false)] {
            let agent_page = session_store
                .query_shell_catalog(
                    session_id,
                    prefix,
                    0,
                    required_visibility_for_list(true, requested_human_only),
                )
                .await
                .expect("agent catalog after user ptys");
            assert_eq!(agent_page.total, 1);
            assert_eq!(agent_page.resources.len(), 1);
            assert_eq!(agent_page.resources[0].id, "proc_model-1");
            assert_eq!(agent_page.next_offset, None);
            assert_eq!(agent_page.revision, baseline_agent.revision);
        }

        let ui_human = session_store
            .query_shell_catalog(
                session_id,
                prefix,
                0,
                required_visibility_for_list(false, Some(true)),
            )
            .await
            .expect("ui human catalog");
        assert_eq!(ui_human.total, 2);
        assert_eq!(ui_human.resources.len(), 2);
        assert!(
            ui_human
                .resources
                .iter()
                .all(|r| r.visibility == ShellVisibility::User)
        );

        let ui_workspace = session_store
            .query_shell_catalog(
                session_id,
                prefix,
                0,
                required_visibility_for_list(false, Some(false)),
            )
            .await
            .expect("ui workspace catalog");
        assert_eq!(ui_workspace.total, 1);
        assert_eq!(ui_workspace.resources.len(), 1);
        assert_eq!(ui_workspace.resources[0].id, "proc_model-1");

        let ui_all = session_store
            .query_shell_catalog(
                session_id,
                prefix,
                0,
                required_visibility_for_list(false, None),
            )
            .await
            .expect("ui unfiltered catalog");
        assert_eq!(ui_all.total, 3);
        assert_eq!(ui_all.resources.len(), 3);
    }
}
