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

//! In-memory desktop QuickTools snapshot registry and deferred Agent tools
//! (`QuickToolsSettingsGet` and `QuickToolsSettingsUpdate`).
//!
//! Device-local QuickTools preferences remain persisted exclusively in the desktop
//! client's `nsh::Storage`. Host keeps only ephemeral connected-client snapshots in
//! memory and removes them immediately when a client's `quickToolsConnect`
//! subscription drops.

use crate::owner::{
    Owner,
    access::RunAccess,
    settings_tools::{
        SettingsMutationPolicy, prepare_mutation_policy_for, verify_execution_policy_for,
    },
};
use maka_agent_api::contract::{
    QuickToolsApplyAck, QuickToolsApplyReply, QuickToolsClientEvent, QuickToolsConnect,
    QuickToolsSync, QuickToolsSyncResult,
};
use maka_agent_facts::{
    configuration::{
        quick_tools::{
            QuickToolCommandInfo, QuickToolsPlatform, QuickToolsPreferenceChange,
            QuickToolsPreferences, QuickToolsPreferencesPatch, QuickToolsSettingsAnswer,
            format_changes_summary, is_valid_client_id,
        },
        validation,
    },
    interaction::{ClosureReason, InteractionOutcome},
    tool_call::ToolRejection,
    tool_output::ToolSuccess,
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_capabilities::call::Scope;
use maka_host_runtime::application::Context;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const GET: &str = "QuickToolsSettingsGet";
pub(crate) const UPDATE: &str = "QuickToolsSettingsUpdate";
pub(crate) const NAMES: &[&str] = &[GET, UPDATE];

const DIRECT_APPLY_TIMEOUT: Duration = Duration::from_secs(15);
const POLICY_SUBJECT: &str = "Quick tools settings";
const OFFLINE_MESSAGE: &str = "No Maka desktop app is currently connected. Open the Maka desktop app on your computer to read or update quick tools settings.";

#[derive(Clone, Debug)]
pub(crate) struct QuickToolsClientSnapshot {
    pub client_id: String,
    pub platform: QuickToolsPlatform,
    pub revision: u64,
    pub settings: QuickToolsPreferences,
    pub commands: Vec<QuickToolCommandInfo>,
}

struct ClientEntry {
    connection_id: u64,
    platform: QuickToolsPlatform,
    revision: u64,
    settings: QuickToolsPreferences,
    commands: Vec<QuickToolCommandInfo>,
    updated_seq: u64,
    sender: mpsc::UnboundedSender<QuickToolsClientEvent>,
}

struct PendingApply {
    client_id: String,
    connection_id: u64,
    platform: QuickToolsPlatform,
    tx: oneshot::Sender<QuickToolsSettingsAnswer>,
}

#[derive(Default)]
struct RegistryState {
    next_connection_id: u64,
    next_seq: u64,
    clients: BTreeMap<String, ClientEntry>,
    pending_applies: BTreeMap<String, PendingApply>,
}

#[derive(Default)]
pub(crate) struct QuickToolsRegistry {
    state: Mutex<RegistryState>,
}

pub(crate) struct RegistrationGuard {
    registry: Arc<QuickToolsRegistry>,
    client_id: String,
    connection_id: u64,
}

impl Drop for RegistrationGuard {
    fn drop(&mut self) {
        self.registry
            .disconnect(&self.client_id, self.connection_id);
    }
}

impl QuickToolsRegistry {
    pub(crate) fn connect(
        self: &Arc<Self>,
        input: QuickToolsConnect,
    ) -> Result<
        (
            RegistrationGuard,
            mpsc::UnboundedReceiver<QuickToolsClientEvent>,
        ),
        String,
    > {
        validate_client_payload(
            &input.client_id,
            input.platform,
            input.revision,
            &input.settings,
        )?;
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(QuickToolsClientEvent::Connected {
            client_id: input.client_id.clone(),
            revision: input.revision,
        });
        let connection_id = {
            let mut state = self.state.lock().expect("quick tools registry lock");
            state.next_connection_id = state.next_connection_id.saturating_add(1);
            state.next_seq = state.next_seq.saturating_add(1);
            let connection_id = state.next_connection_id;
            let seq = state.next_seq;
            if let Some(previous) = state.clients.insert(
                input.client_id.clone(),
                ClientEntry {
                    connection_id,
                    platform: input.platform,
                    revision: input.revision,
                    settings: input.settings,
                    commands: input.commands,
                    updated_seq: seq,
                    sender: tx,
                },
            ) {
                state.pending_applies.retain(|_, pending| {
                    !(pending.client_id == input.client_id
                        && pending.connection_id == previous.connection_id)
                });
            }
            connection_id
        };
        Ok((
            RegistrationGuard {
                registry: Arc::clone(self),
                client_id: input.client_id,
                connection_id,
            },
            rx,
        ))
    }

    fn disconnect(&self, client_id: &str, connection_id: u64) {
        let mut state = self.state.lock().expect("quick tools registry lock");
        if state
            .clients
            .get(client_id)
            .is_some_and(|entry| entry.connection_id == connection_id)
        {
            state.clients.remove(client_id);
        }
        state.pending_applies.retain(|_, pending| {
            !(pending.client_id == client_id && pending.connection_id == connection_id)
        });
    }

    pub(crate) fn sync(&self, input: QuickToolsSync) -> Result<QuickToolsSyncResult, String> {
        validate_client_payload(
            &input.client_id,
            input.platform,
            input.revision,
            &input.settings,
        )?;
        let mut state = self.state.lock().expect("quick tools registry lock");
        state.next_seq = state.next_seq.saturating_add(1);
        let seq = state.next_seq;
        let Some(entry) = state.clients.get_mut(&input.client_id) else {
            return Ok(QuickToolsSyncResult {
                accepted: false,
                revision: 0,
            });
        };
        if input.revision < entry.revision {
            return Ok(QuickToolsSyncResult {
                accepted: false,
                revision: entry.revision,
            });
        }
        entry.platform = input.platform;
        entry.revision = input.revision;
        entry.settings = input.settings;
        entry.commands = input.commands;
        entry.updated_seq = seq;
        Ok(QuickToolsSyncResult {
            accepted: true,
            revision: entry.revision,
        })
    }

    pub(crate) fn record_observed_state(
        &self,
        client_id: &str,
        revision: u64,
        settings: QuickToolsPreferences,
    ) {
        let mut state = self.state.lock().expect("quick tools registry lock");
        state.next_seq = state.next_seq.saturating_add(1);
        let seq = state.next_seq;
        if let Some(entry) = state.clients.get_mut(client_id)
            && revision >= entry.revision
        {
            entry.revision = revision;
            entry.settings = settings;
            entry.updated_seq = seq;
        }
    }

    pub(crate) fn snapshot(
        &self,
        requested_client_id: Option<&str>,
    ) -> Option<QuickToolsClientSnapshot> {
        let state = self.state.lock().expect("quick tools registry lock");
        let (client_id, entry) = match requested_client_id {
            Some(id) => (id, state.clients.get(id)?),
            None => state
                .clients
                .iter()
                .max_by_key(|(_, entry)| entry.updated_seq)
                .map(|(id, entry)| (id.as_str(), entry))?,
        };
        Some(QuickToolsClientSnapshot {
            client_id: client_id.to_owned(),
            platform: entry.platform,
            revision: entry.revision,
            settings: entry.settings.clone(),
            commands: entry.commands.clone(),
        })
    }

    pub(crate) fn dispatch_direct_apply(
        &self,
        client_id: &str,
        expected_revision: u64,
        expected_before: QuickToolsPreferences,
        patch: QuickToolsPreferencesPatch,
        changes: Vec<QuickToolsPreferenceChange>,
    ) -> Result<(String, oneshot::Receiver<QuickToolsSettingsAnswer>), String> {
        let request_id = format!("qt_apply_{}", Uuid::new_v4().simple());
        let (tx, rx) = oneshot::channel();
        let mut state = self.state.lock().expect("quick tools registry lock");
        let (connection_id, platform) = {
            let Some(entry) = state.clients.get(client_id) else {
                return Err(OFFLINE_MESSAGE.into());
            };
            let event = QuickToolsClientEvent::Apply {
                request_id: request_id.clone(),
                expected_revision,
                expected_before,
                patch,
                changes,
            };
            if entry.sender.send(event).is_err() {
                return Err(OFFLINE_MESSAGE.into());
            }
            (entry.connection_id, entry.platform)
        };
        state.pending_applies.insert(
            request_id.clone(),
            PendingApply {
                client_id: client_id.to_owned(),
                connection_id,
                platform,
                tx,
            },
        );
        Ok((request_id, rx))
    }

    pub(crate) fn cancel_pending_apply(&self, request_id: &str) {
        let mut state = self.state.lock().expect("quick tools registry lock");
        state.pending_applies.remove(request_id);
    }

    pub(crate) fn complete_direct_apply(
        &self,
        reply: QuickToolsApplyReply,
    ) -> Result<QuickToolsApplyAck, String> {
        if !is_valid_client_id(&reply.client_id) {
            return Err("invalid clientId".into());
        }
        let pending = {
            let mut state = self.state.lock().expect("quick tools registry lock");
            let matches = state
                .pending_applies
                .get(&reply.request_id)
                .is_some_and(|pending| pending.client_id == reply.client_id);
            if !matches {
                return Ok(QuickToolsApplyAck { accepted: false });
            }
            state.pending_applies.remove(&reply.request_id)
        };
        let Some(pending) = pending else {
            return Ok(QuickToolsApplyAck { accepted: false });
        };
        reply
            .result
            .validate_for_platform(pending.platform)
            .map_err(str::to_owned)?;
        let _ = pending.tx.send(reply.result);
        Ok(QuickToolsApplyAck { accepted: true })
    }
}

fn validate_client_payload(
    client_id: &str,
    platform: QuickToolsPlatform,
    revision: u64,
    settings: &QuickToolsPreferences,
) -> Result<(), String> {
    if !is_valid_client_id(client_id) {
        return Err("invalid clientId".into());
    }
    validation::revision(revision, false)?;
    settings.validate(platform)?;
    Ok(())
}

impl Owner {
    pub(crate) async fn quick_tools_connect(
        self: &Arc<Self>,
        input: QuickToolsConnect,
        context: Context,
    ) -> Result<Value, String> {
        if context.scope().identity.agent().is_some() {
            return Err("agent_quick_tools_user_client_required".into());
        }
        let mut ticket = context
            .scope()
            .resources
            .reserve()
            .map_err(|error| error.to_string())?;
        ticket.start();
        let (guard, mut rx) = match self.quick_tools.connect(input) {
            Ok(connected) => connected,
            Err(error) => {
                ticket.complete(Ok(()));
                return Err(error);
            }
        };
        let stop = self.stop.clone();
        let cancel = context.scope().cancellation.clone();
        let result = async {
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return Err("agent_quick_tools_closed".into()),
                    _ = cancel.cancelled() => return Err("agent_quick_tools_cancelled".into()),
                    event = rx.recv() => {
                        let Some(event) = event else {
                            return Err("agent_quick_tools_closed".into());
                        };
                        let encoded = serde_json::to_value(event).map_err(|error| error.to_string())?;
                        context.emit(encoded).await?;
                    }
                }
            }
        }
        .await;
        drop(guard);
        ticket.complete(Ok(()));
        result
    }

    pub(crate) fn quick_tools_sync(
        &self,
        input: QuickToolsSync,
        scope: &Scope,
    ) -> Result<QuickToolsSyncResult, String> {
        if scope.identity.agent().is_some() {
            return Err("agent_quick_tools_user_client_required".into());
        }
        self.quick_tools.sync(input)
    }

    pub(crate) fn quick_tools_apply_result(
        &self,
        input: QuickToolsApplyReply,
        scope: &Scope,
    ) -> Result<QuickToolsApplyAck, String> {
        if scope.identity.agent().is_some() {
            return Err("agent_quick_tools_user_client_required".into());
        }
        self.quick_tools.complete_direct_apply(input)
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetInput {
    /// Optional desktop client identifier when targeting a specific connected desktop app.
    #[serde(default)]
    client_id: Option<String>,
}

#[derive(Clone, Debug)]
struct UpdateRequest {
    client_id: Option<String>,
    expected_revision: Option<u64>,
    patch: QuickToolsPreferencesPatch,
}

fn schema_for<T: schemars::JsonSchema>() -> Value {
    maka_tool_catalog::input::inline_refs(
        serde_json::to_value(schemars::schema_for!(T)).expect("quick tools tool schema"),
    )
}

fn update_input_schema() -> Value {
    let mut schema = schema_for::<QuickToolsPreferencesPatch>();
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        properties.insert(
            "expectedRevision".into(),
            json!({
                "type": "integer",
                "format": "uint64",
                "minimum": 0,
                "maximum": validation::MAX_SAFE_INTEGER,
                "description": "Optional optimistic-concurrency revision from QuickToolsSettingsGet or a previous QuickToolsSettingsUpdate. When omitted, the snapshot revision captured during preparation is used for CAS."
            }),
        );
        properties.insert(
            "clientId".into(),
            json!({
                "type": "string",
                "minLength": 1,
                "description": "Optional desktop client identifier returned by QuickToolsSettingsGet."
            }),
        );
    }
    schema
}

fn parse_update_input(input: Value) -> Result<UpdateRequest, String> {
    let mut map = match input {
        Value::Object(map) => map,
        _ => return Err("expected JSON object".into()),
    };
    let expected_revision = match map.remove("expectedRevision") {
        Some(raw) => {
            let revision: u64 = serde_json::from_value(raw)
                .map_err(|error| format!("invalid expectedRevision: {error}"))?;
            validation::revision(revision, false)?;
            Some(revision)
        }
        None => None,
    };
    let client_id = match map.remove("clientId") {
        Some(raw) => {
            let id: String = serde_json::from_value(raw)
                .map_err(|error| format!("invalid clientId: {error}"))?;
            if !is_valid_client_id(&id) {
                return Err("invalid clientId".into());
            }
            Some(id)
        }
        None => None,
    };
    let patch: QuickToolsPreferencesPatch =
        serde_json::from_value(Value::Object(map)).map_err(|error| error.to_string())?;
    Ok(UpdateRequest {
        client_id,
        expected_revision,
        patch,
    })
}

pub(in crate::owner) fn declarations() -> Vec<ToolRegistration> {
    [
        (
            GET,
            "Read current whitelisted desktop Quick Tools settings (toolsEnabled, launcherShortcut, command shortcuts/aliases, clipboardHistoryLimit, quickQaSyncQuestions, and screenshot color/size/pictureBoxes) along with the client revision and available commands. Returns available: false when no Maka desktop app is connected.",
            schema_for::<GetInput>(),
            ToolSemantics::Parallel,
        ),
        (
            UPDATE,
            "Update whitelisted desktop Quick Tools settings (toolsEnabled, launcherShortcut, per-command shortcut/alias patches, clipboardHistoryLimit, quickQaSyncQuestions, and screenshot color/size/pictureBoxes). ONLY call this tool when the user explicitly asks to change Quick Tools settings; never call during background automations, scheduled tasks, patrols, worker runs, messaging channels, or external/Room messages (which are denied). Rejects excluded fields such as screenshot.folder, file-search roots, dictation settings, usage history, and plugin enable/disable. Changes are applied locally on the desktop app with CAS conflict detection and real OS shortcut registration rollback on conflict.",
            update_input_schema(),
            ToolSemantics::ExclusiveStep,
        ),
    ]
    .into_iter()
    .map(|(name, description, input_schema, semantics)| ToolRegistration {
        definition: ToolDefinition {
            provider: None,
            name: name.into(),
            description: description.into(),
            input_schema,
            output_schema: None,
            freeform: None,
        },
        nesting: ToolNesting::Nestable,
        semantics,
        handler: ToolHandler::Declaration(name.into()),
    })
    .collect()
}

pub(in crate::owner) fn bind_for_run(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    declarations: &crate::tools::Declarations,
    tools: maka_tools::ToolCatalog,
) -> Result<maka_tools::ToolCatalog, String> {
    let present: Vec<&str> = NAMES
        .iter()
        .copied()
        .filter(|name| tools.contains(name))
        .collect();
    if present.is_empty() {
        return Ok(tools);
    }
    let preparer: Arc<dyn ToolPreparer> = Arc::new(QuickToolsSettingsTools { owner, access });
    let handlers: Vec<_> = present
        .iter()
        .map(|name| ((*name).to_owned(), ToolHandler::Prepared(preparer.clone())))
        .collect();
    tools
        .excluding(&present)
        .with_rebound_from(declarations.as_catalog(), handlers)
        .map_err(|error| error.to_string())
}

struct QuickToolsSettingsTools {
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
}

impl ToolPreparer for QuickToolsSettingsTools {
    fn names(&self) -> Vec<String> {
        NAMES.iter().map(|name| (*name).to_owned()).collect()
    }

    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let owner = self.owner.clone();
        let access = self.access.clone();
        Box::pin(async move {
            access.target_for_context(&context).await.map_err(|error| {
                ToolRejection::PreparationFailed {
                    message: error.to_string(),
                }
            })?;
            match name.as_str() {
                GET => {
                    let parsed: GetInput = serde_json::from_value(input).map_err(|error| {
                        ToolRejection::InvalidInput {
                            message: format!("Invalid QuickToolsSettingsGet arguments: {error}"),
                        }
                    })?;
                    if let Some(id) = &parsed.client_id
                        && !is_valid_client_id(id)
                    {
                        return Err(ToolRejection::InvalidInput {
                            message: "Invalid QuickToolsSettingsGet arguments: invalid clientId"
                                .into(),
                        });
                    }
                    Ok(PreparedEffect::new(move |cancel| {
                        Box::pin(execute_get(owner, parsed.client_id, cancel))
                    }))
                }
                UPDATE => {
                    let request = parse_update_input(input).map_err(|message| {
                        ToolRejection::InvalidInput {
                            message: format!(
                                "Invalid QuickToolsSettingsUpdate arguments: {message}"
                            ),
                        }
                    })?;
                    prepare_update(owner, access, request, context, cancellation).await
                }
                _ => Err(ToolRejection::Unavailable),
            }
        })
    }
}

async fn execute_get(
    owner: Arc<Owner>,
    client_id: Option<String>,
    cancellation: CancellationToken,
) -> Result<ToolSuccess, ToolError> {
    if cancellation.is_cancelled() {
        return Err(ToolError::Failed("QuickToolsSettingsGet cancelled".into()));
    }
    let Some(snapshot) = owner.quick_tools.snapshot(client_id.as_deref()) else {
        return Ok(ToolSuccess::from(json!({
            "available": false,
            "reason": "no_desktop_client",
            "message": OFFLINE_MESSAGE,
        })));
    };
    Ok(ToolSuccess::from(json!({
        "available": true,
        "clientId": snapshot.client_id,
        "platform": snapshot.platform,
        "revision": snapshot.revision,
        "settings": snapshot.settings,
        "commands": snapshot.commands,
    })))
}

fn format_answer_result(
    owner: &Owner,
    client_id: &str,
    platform: QuickToolsPlatform,
    answer: QuickToolsSettingsAnswer,
) -> ToolSuccess {
    match answer {
        QuickToolsSettingsAnswer::Applied {
            revision,
            settings,
            changes,
        } => {
            owner
                .quick_tools
                .record_observed_state(client_id, revision, settings.clone());
            ToolSuccess::from(json!({
                "status": "updated",
                "clientId": client_id,
                "platform": platform,
                "revision": revision,
                "settings": settings,
                "changes": changes,
            }))
        }
        QuickToolsSettingsAnswer::Conflict {
            expected_revision,
            actual_revision,
            settings,
            conflicting_fields,
        } => {
            owner
                .quick_tools
                .record_observed_state(client_id, actual_revision, settings.clone());
            ToolSuccess::from(json!({
                "status": "conflict",
                "clientId": client_id,
                "platform": platform,
                "expectedRevision": expected_revision,
                "actualRevision": actual_revision,
                "conflictingFields": conflicting_fields,
                "settings": settings,
                "message": "Quick tools settings changed on the desktop client before confirmation. No changes were written. Review the latest settings and ask the user to confirm again.",
            }))
        }
        QuickToolsSettingsAnswer::ShortcutFailed {
            revision,
            settings,
            failures,
        } => {
            owner
                .quick_tools
                .record_observed_state(client_id, revision, settings.clone());
            ToolSuccess::from(json!({
                "status": "shortcut_failed",
                "clientId": client_id,
                "platform": platform,
                "revision": revision,
                "settings": settings,
                "failures": failures,
                "message": "One or more global shortcuts could not be registered by the operating system. Failed shortcuts were rolled back.",
            }))
        }
        QuickToolsSettingsAnswer::Rejected {} => ToolSuccess::from(json!({
            "status": "rejected",
            "clientId": client_id,
            "platform": platform,
            "message": "The user declined the quick tools settings update. No local changes were written.",
        })),
    }
}

async fn prepare_update(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    request: UpdateRequest,
    context: ToolCallContext,
    _cancellation: CancellationToken,
) -> Result<PreparedEffect, ToolRejection> {
    let policy = prepare_mutation_policy_for(&owner, &access, &context, POLICY_SUBJECT)
        .await
        .map_err(|message| ToolRejection::PreparationFailed { message })?;
    if let SettingsMutationPolicy::Denied(message) = policy {
        return Err(ToolRejection::PolicyDenied { message });
    }

    let Some(snapshot) = owner.quick_tools.snapshot(request.client_id.as_deref()) else {
        return Ok(PreparedEffect::new(move |_| {
            Box::pin(async move { Err(ToolError::Failed(OFFLINE_MESSAGE.into())) })
        }));
    };

    if let Some(expected_revision) = request.expected_revision
        && expected_revision != snapshot.revision
    {
        let actual = snapshot.revision;
        return Ok(PreparedEffect::new(move |_| {
            Box::pin(async move {
                Err(ToolError::Failed(format!(
                    "Quick tools settings revision conflict: expected {expected_revision}, actual {actual}. Call QuickToolsSettingsGet to read the latest revision and retry."
                )))
            })
        }));
    }

    let (_, changes) = request
        .patch
        .apply(&snapshot.settings, snapshot.platform, &snapshot.commands)
        .map_err(|message| ToolRejection::InvalidInput {
            message: format!("Invalid QuickToolsSettingsUpdate arguments: {message}"),
        })?;

    if changes.is_empty() {
        let payload = json!({
            "status": "unchanged",
            "clientId": snapshot.client_id,
            "platform": snapshot.platform,
            "revision": snapshot.revision,
            "settings": snapshot.settings,
            "changes": [],
        });
        return Ok(PreparedEffect::new(move |_| {
            Box::pin(async move { Ok(ToolSuccess::from(payload)) })
        }));
    }

    let cas_revision = request.expected_revision.unwrap_or(snapshot.revision);
    let summary = format_changes_summary(&changes);
    let patch = request.patch;

    match policy {
        SettingsMutationPolicy::Denied(message) => Err(ToolRejection::PolicyDenied { message }),
        SettingsMutationPolicy::RequireApproval => Ok(PreparedEffect::new(move |cancel| {
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err(ToolError::Failed(
                        "QuickToolsSettingsUpdate cancelled".into(),
                    ));
                }
                verify_execution_policy_for(&owner, &access, true, true, POLICY_SUBJECT).await?;
                let record = access
                    .establish_quick_tools_settings(
                        &context,
                        &snapshot.client_id,
                        snapshot.platform,
                        cas_revision,
                        &snapshot.settings,
                        &patch,
                        &changes,
                        &summary,
                        &cancel,
                    )
                    .await?;
                let outcome =
                    maka_agent_authority::interaction_wait::wait(&*access, &record, &cancel)
                        .await
                        .map_err(|error| ToolError::Failed(error.into()))?;
                match outcome {
                    InteractionOutcome::QuickToolsSettingsResult { result, .. } => {
                        Ok(format_answer_result(
                            &owner,
                            &snapshot.client_id,
                            snapshot.platform,
                            result,
                        ))
                    }
                    InteractionOutcome::Closure {
                        reason: ClosureReason::Steered,
                        ..
                    } => Err(ToolError::Failed(
                        "Not executed: superseded by new user input".into(),
                    )),
                    InteractionOutcome::Closure { .. } => Ok(ToolSuccess::from(json!({
                        "status": "rejected",
                        "clientId": snapshot.client_id,
                        "platform": snapshot.platform,
                        "reason": "cancelled",
                        "message": "Quick tools settings update was cancelled.",
                    }))),
                    _ => Err(ToolError::Failed(
                        "Quick tools settings confirmation outcome invalid".into(),
                    )),
                }
            })
        })),
        SettingsMutationPolicy::AllowDirect => Ok(PreparedEffect::new(move |cancel| {
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err(ToolError::Failed(
                        "QuickToolsSettingsUpdate cancelled".into(),
                    ));
                }
                verify_execution_policy_for(&owner, &access, false, false, POLICY_SUBJECT).await?;
                let (request_id, rx) = owner
                    .quick_tools
                    .dispatch_direct_apply(
                        &snapshot.client_id,
                        cas_revision,
                        snapshot.settings,
                        patch,
                        changes,
                    )
                    .map_err(ToolError::Failed)?;
                let answer = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        owner.quick_tools.cancel_pending_apply(&request_id);
                        return Err(ToolError::Failed("QuickToolsSettingsUpdate cancelled".into()));
                    }
                    result = tokio::time::timeout(DIRECT_APPLY_TIMEOUT, rx) => match result {
                        Ok(Ok(answer)) => answer,
                        Ok(Err(_)) => {
                            return Err(ToolError::Failed(
                                "The desktop client disconnected while applying quick tools settings.".into(),
                            ));
                        }
                        Err(_) => {
                            owner.quick_tools.cancel_pending_apply(&request_id);
                            return Err(ToolError::Failed(
                                "Timed out waiting for the desktop client to apply quick tools settings.".into(),
                            ));
                        }
                    }
                };
                Ok(format_answer_result(
                    &owner,
                    &snapshot.client_id,
                    snapshot.platform,
                    answer,
                ))
            })
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        configuration::{
            CatalogMutationResult,
            quick_tools::{
                ClipboardHistoryLimit, QuickCommandChoice, QuickToolsShortcutFailure,
                QuickToolsShortcutFailureReason, ScreenshotInkColor, ScreenshotInkSize,
            },
        },
        execution::SandboxMode,
        provider::Credential,
    };
    use maka_capabilities::call::Identity;
    use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};
    use maka_event_log::{
        ROOT_MIGRATIONS, RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use maka_host_runtime::application::{
        Attachments, NativeActivation, NativeRegistry, NativeRequest, NativeServices, Subscription,
        host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
    };
    use maka_mock_ai::{
        ControlPlaneConfig, FinishReason, MockAiBuilder, MockAiServer, ModelEntry,
        NormalizedRequest, NormalizedRole, TurnPlan, Usage,
    };
    use maka_packages::Package;
    use maka_plugin_core::{
        contract::{Availability, Cardinality, Export, Import},
        operation::{OperationOutcome, OperationResult, Receipt},
        package::{Declaration, EntryDeclaration, Implementation},
    };
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Mutex as AsyncMutex;

    const MODEL: &str = "gpt-5.4";
    const AGENT_KEY: &str = "00000000-0000-4000-8000-000000000001";
    const GATEWAY_KEY: &str = "00000000-0000-4000-8000-000000000002";

    #[tokio::test]
    async fn registry_connect_sync_disconnect_and_reconnect_cleanup() {
        let registry = Arc::new(QuickToolsRegistry::default());
        assert!(registry.snapshot(None).is_none());

        let (guard1, mut rx1) = registry
            .connect(QuickToolsConnect {
                client_id: "desktop-macos-1".into(),
                platform: QuickToolsPlatform::Macos,
                revision: 1,
                settings: QuickToolsPreferences::default(),
                commands: vec![QuickToolCommandInfo {
                    key: "clipboard-history-ui/tool/clipboard".into(),
                    title: "Clipboard history".into(),
                    keywords: vec!["cb".into()],
                }],
            })
            .expect("connect 1");
        assert!(matches!(
            rx1.recv().await,
            Some(QuickToolsClientEvent::Connected { revision: 1, .. })
        ));

        let snap = registry.snapshot(None).expect("snapshot online");
        assert_eq!(snap.client_id, "desktop-macos-1");
        assert_eq!(snap.revision, 1);

        let updated = QuickToolsPreferences {
            clipboard_history_limit: ClipboardHistoryLimit::L100,
            ..Default::default()
        };
        let synced = registry
            .sync(QuickToolsSync {
                client_id: "desktop-macos-1".into(),
                platform: QuickToolsPlatform::Macos,
                revision: 2,
                settings: updated.clone(),
                commands: vec![],
            })
            .expect("sync 2");
        assert!(synced.accepted);
        assert_eq!(synced.revision, 2);

        let stale = registry
            .sync(QuickToolsSync {
                client_id: "desktop-macos-1".into(),
                platform: QuickToolsPlatform::Macos,
                revision: 1,
                settings: QuickToolsPreferences::default(),
                commands: vec![],
            })
            .expect("stale sync");
        assert!(!stale.accepted);
        assert_eq!(stale.revision, 2);

        // Reconnect supersedes old connection; dropping old guard must not remove new entry.
        let (guard2, _rx2) = registry
            .connect(QuickToolsConnect {
                client_id: "desktop-macos-1".into(),
                platform: QuickToolsPlatform::Macos,
                revision: 3,
                settings: updated.clone(),
                commands: vec![],
            })
            .expect("connect 2");
        drop(guard1);
        let snap2 = registry
            .snapshot(Some("desktop-macos-1"))
            .expect("new connection survives old guard drop");
        assert_eq!(snap2.revision, 3);

        let (_req_id, apply_rx) = registry
            .dispatch_direct_apply(
                "desktop-macos-1",
                3,
                updated,
                QuickToolsPreferencesPatch {
                    tools_enabled: Some(true),
                    ..Default::default()
                },
                vec![QuickToolsPreferenceChange {
                    field: "toolsEnabled".into(),
                    before: json!(false),
                    after: json!(true),
                }],
            )
            .expect("dispatch");
        drop(guard2);
        assert!(registry.snapshot(None).is_none());
        assert!(apply_rx.await.is_err());
    }

    fn returned_result(
        reply: &maka_plugin_core::operation::OperationReply,
    ) -> Result<Value, String> {
        match &reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Ok(value.clone()),
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Failure { diagnostic },
                    },
                ..
            } => Err(diagnostic.clone()),
            other => panic!("unexpected operation receipt: {other:?}"),
        }
    }

    fn tool_call(id: &str, name: &str, input: Value) -> Option<TurnPlan> {
        Some(
            TurnPlan::new()
                .push_tool_call(id.to_owned(), name, input)
                .with_usage(Usage::new(25, 8))
                .finish(FinishReason::ToolCalls),
        )
    }

    fn reply(text: &str) -> Option<TurnPlan> {
        Some(
            TurnPlan::new()
                .push_text(text)
                .with_usage(Usage::new(20, 8))
                .finish(FinishReason::Stop),
        )
    }

    fn last_tool(request: &NormalizedRequest) -> Option<&str> {
        request
            .messages
            .last()
            .filter(|message| message.role == NormalizedRole::Tool)
            .map(|message| message.text.as_str())
    }

    #[derive(Default)]
    struct Script {
        calls: AtomicUsize,
        outputs: AsyncMutex<Vec<String>>,
    }

    impl Script {
        async fn all(&self) -> Vec<String> {
            self.outputs.lock().await.clone()
        }
    }

    async fn mock_ai<F, Fut>(script: Arc<Script>, plan: F) -> MockAiServer
    where
        F: Fn(Arc<Script>, NormalizedRequest, usize) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Option<TurnPlan>> + Send + 'static,
    {
        MockAiBuilder::new()
            .control(ControlPlaneConfig {
                models: vec![ModelEntry::simple(MODEL)],
                ..Default::default()
            })
            .handler_async(move |request, _| {
                let n = script.calls.fetch_add(1, Ordering::SeqCst);
                let output = last_tool(&request).map(str::to_owned);
                let script = script.clone();
                let planned = plan(script.clone(), request, n);
                async move {
                    if let Some(output) = output {
                        script.outputs.lock().await.push(output);
                    }
                    planned.await
                }
            })
            .start()
            .await
            .expect("start mock ai")
    }

    fn package(id: &str, entry: EntryDeclaration) -> Package {
        let manifest = json!({
            "schemaVersion": 1,
            "id": id,
            "displayName": id,
            "description": "test",
            "application": Declaration {
                host: Some(entry),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        });
        Package::new(BTreeMap::from([(
            "maka.extension.json".into(),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )]))
        .expect("test package")
    }

    fn service_tool(name: &str, method: &str) -> Value {
        serde_json::to_value(maka_agent_api::contract::ServiceTool {
            nestable: false,
            input: Default::default(),
            presentation: None,
            title: None,
            result: maka_agent_api::contract::ToolResult::Json,
            confirmation: maka_agent_api::contract::ToolConfirmation::Preapproved,
            name: name.into(),
            description: name.into(),
            target: maka_plugin_core::contract::ServiceTarget::Export {
                name: crate::EXPORT.into(),
            },
            method: method.into(),
        })
        .expect("service tool")
    }

    struct BoundaryFixture {
        services: NativeServices,
        _host: Arc<Host>,
        connection_id: String,
        ws_path: String,
        _mock: MockAiServer,
        _temp: tempfile::TempDir,
    }

    impl BoundaryFixture {
        async fn open(mock: MockAiServer, bot: bool, access: &str, sandbox: SandboxMode) -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let ws_dir = temp.path().join("workspace");
            std::fs::create_dir_all(&ws_dir).expect("workspace dir");
            let root = Arc::new(
                RootOwner::create(
                    &temp.path().join("root"),
                    &RootNamespaces {
                        ownership: temp.path().join("ownership"),
                        control: temp.path().join("control"),
                    },
                )
                .expect("create root"),
            );
            let config = Arc::new(
                maka_config::ConfigurationStore::for_root(root.clone())
                    .await
                    .expect("open config"),
            );
            assert!(matches!(
                config
                    .set_chat_defaults(
                        0,
                        maka_agent_facts::configuration::policy::ChatDefaults {
                            sandbox_mode: sandbox,
                        },
                    )
                    .await
                    .expect("set chat defaults"),
                maka_agent_facts::configuration::policy::RuntimePolicyMutationResult::Committed { .. }
            ));

            let provider = json!({
                "packageId": "maka.providers",
                "entryId": "maka.providers",
                "scope": "profile",
                "name": "openai-compatible"
            });
            let base = mock.base_url();
            let CatalogMutationResult::Committed {
                connection: Some(connection),
                ..
            } = config
                .create_connection(
                    serde_json::from_value(json!({
                        "expectedCatalogRevision": 0,
                        "connection": {
                            "slug": "quicktools-boundary-fixture",
                            "name": "QuickTools Boundary Fixture",
                            "provider": provider,
                            "configuration": { "baseUrl": base },
                            "enabled": true,
                            "enabledModelIds": [MODEL],
                            "modelOverrides": {
                                MODEL: { "contextWindow": 128000, "codeMode": false }
                            }
                        }
                    }))
                    .expect("connection input"),
                )
                .await
                .expect("create connection")
            else {
                panic!("expected committed connection");
            };
            let LoginPreparation::Ready(login) = config
                .prepare_oauth_login(
                    serde_json::from_value(json!({
                        "expectedCredential": null,
                        "attemptId": Uuid::new_v4(),
                        "target": {
                            "kind": "existing",
                            "expected": {
                                "connectionId": connection.connection_id,
                                "revision": connection.revision,
                                "provider": provider,
                                "slug": "quicktools-boundary-fixture",
                                "configuration": { "baseUrl": base }
                            },
                            "configuration": { "baseUrl": base }
                        },
                        "authentication": {
                            "method": "api-key",
                            "input": { "apiKey": "qt-test-key" }
                        }
                    }))
                    .expect("login input"),
                )
                .await
                .expect("prepare credential")
            else {
                panic!("expected ready login");
            };
            assert!(login.claim().await.expect("claim login"));
            assert!(matches!(
                login
                    .complete(
                        Credential {
                            secret: "qt-test-key".into(),
                            refresh_at: None,
                        },
                        1,
                    )
                    .await
                    .expect("complete login"),
                LoginCompletion::Committed(_)
            ));
            let catalog_revision = config.catalog().await.expect("catalog").revision;
            assert!(matches!(
                config
                    .set_default_target(
                        serde_json::from_value(json!({
                            "expectedCatalogRevision": catalog_revision,
                            "target": {
                                "connectionId": connection.connection_id,
                                "modelId": MODEL
                            }
                        }))
                        .expect("default target"),
                    )
                    .await
                    .expect("set default target"),
                CatalogMutationResult::Committed { .. }
            ));

            let mut migrations = ROOT_MIGRATIONS.to_vec();
            migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
            let store = Arc::new(
                RootStore::open(root, &migrations)
                    .await
                    .expect("open root store"),
            );
            let data = store.data_writer().expect("data writer");
            let state = maka_agent_state::Store::new(
                data.clone(),
                maka_agent_state::DriverDomain::new(data).expect("driver domain"),
            )
            .expect("agent state");

            let (tx, rx) = oneshot::channel::<NativeServices>();
            let tx = Arc::new(AsyncMutex::new(Some(tx)));
            let mut native = NativeRegistry::default();
            crate::provide(
                &mut native,
                Arc::new(maka_providers::catalog::Catalog::new(
                    maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
                )),
                state,
                std::env::current_exe().expect("current exe"),
            )
            .expect("provide agent");
            native
                .insert(
                    "test.gateway".into(),
                    Arc::new(move |ctx, _| {
                        let tx = tx.clone();
                        Box::pin(async move {
                            if let Some(sender) = tx.lock().await.take() {
                                let _ = sender.send(ctx.services());
                            }
                            NativeActivation {
                                exports: Ok(BTreeMap::new()),
                                owner: Arc::new(()),
                            }
                        })
                    }),
                )
                .expect("insert gateway");

            let agent_pkg = package(
                "test.agent",
                EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: crate::IMPLEMENTATION.into(),
                    },
                    configuration: crate::configuration_schema().into(),
                    imports: BTreeMap::new(),
                    exports: BTreeMap::from([(
                        crate::EXPORT.into(),
                        Export {
                            contract: crate::contract(),
                            availability: Availability::Required,
                        },
                    )]),
                },
            );
            let gateway_pkg = package(
                "test.gateway",
                EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway".into(),
                    },
                    configuration: json!({"type": "object"}).into(),
                    imports: BTreeMap::from([(
                        "agent".into(),
                        Import {
                            contract: crate::contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                },
            );
            let mut values = json!({
                "permissions": {
                    "access": access,
                    "requestPermissions": true
                },
                "tools": [
                    service_tool("SessionCreate", "sessionCreate"),
                    service_tool("SessionSend", "sessionSend")
                ]
            });
            if bot {
                values["bot"] = json!(true);
            }
            let deployment = Uuid::new_v4();
            let source = store
                .commit_application(
                    deployment,
                    0,
                    serde_json::from_value(json!({
                        "instances": {
                            "agent": {
                                "key": AGENT_KEY,
                                "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                                "usePackage": "host",
                                "configuration": { "values": values }
                            },
                            "gateway": {
                                "key": GATEWAY_KEY,
                                "package": { "source": "pinned", "package": gateway_pkg.application_ref() },
                                "usePackage": "host",
                                "bindings": {
                                    "agent": [{ "kind": "instance", "path": ["agent"], "export": crate::EXPORT }]
                                }
                            }
                        }
                    }))
                    .expect("application spec"),
                    vec![],
                    vec![agent_pkg, gateway_pkg],
                )
                .await
                .expect("commit application");
            let configuration = HostConfiguration::PublicHost {
                endpoints: serde_json::from_value(json!({
                    "agent": {
                        "consumer": [GATEWAY_KEY],
                        "import": "agent",
                        "grant": {
                            "methods": [
                                "create", "sessionCreate", "openBot", "send", "work", "observe",
                                "queue", "pendingInteractions", "interaction", "respond",
                                "quickToolsConnect", "quickToolsSync", "quickToolsApplyResult"
                            ],
                            "recovery": false
                        }
                    }
                }))
                .expect("endpoints"),
                product_methods: Default::default(),
            };
            store
                .select_committed_application_launch(
                    source,
                    serde_json::to_value(&configuration).expect("host config json"),
                )
                .await
                .expect("select launch");
            let host = Host::open_with_options(
                store,
                deployment,
                native,
                None,
                configuration,
                Options {
                    lifecycle_mode: LifecycleMode::Ephemeral,
                    ..Default::default()
                },
            )
            .await
            .expect("open host");
            Self {
                services: rx.await.expect("gateway services"),
                _host: host,
                connection_id: connection.connection_id,
                ws_path: ws_dir.to_string_lossy().into_owned(),
                _mock: mock,
                _temp: temp,
            }
        }

        fn request(&self, cancel: CancellationToken) -> NativeRequest {
            self.services
                .request(
                    Identity::Remote {
                        request_id: Uuid::new_v4(),
                    },
                    cancel,
                )
                .expect("user request")
        }

        async fn query(&self, method: &str, input: Value) -> Value {
            self.request(CancellationToken::new())
                .call("agent", 0, method.into(), input, Attachments::new())
                .expect("call")
                .await
                .expect("query response")
        }

        async fn mutate(&self, method: &str, input: Value) -> Value {
            let reply = self
                .request(CancellationToken::new())
                .mutate(
                    "agent",
                    0,
                    method.into(),
                    input,
                    Uuid::new_v4(),
                    json!({}),
                    Attachments::new(),
                )
                .expect("mutate")
                .await
                .expect("mutate response");
            returned_result(&reply).expect("mutate result")
        }

        async fn connect_desktop(
            &self,
            client_id: &str,
            revision: u64,
            settings: &QuickToolsPreferences,
        ) -> (NativeRequest, Subscription) {
            let req = self.request(CancellationToken::new());
            let mut stream = req
                .subscribe(
                    "agent",
                    0,
                    "quickToolsConnect".into(),
                    json!({
                        "clientId": client_id,
                        "platform": "macos",
                        "revision": revision,
                        "settings": settings,
                        "commands": [{
                            "key": "clipboard-history-ui/tool/clipboard",
                            "title": "Clipboard history",
                            "keywords": ["cb", "clipboard"]
                        }]
                    }),
                    Attachments::new(),
                )
                .expect("subscribe")
                .await
                .expect("quickToolsConnect stream");
            let first = stream.recv().await.expect("connected event");
            assert_eq!(first["kind"], "connected", "{first}");
            (req, stream)
        }

        fn backend(&self) -> Value {
            json!({
                "kind": "model",
                "connectionId": self.connection_id,
                "modelId": MODEL,
                "thinkingLevel": null
            })
        }

        async fn create_session(&self, title: &str) -> String {
            let created = self
                .mutate(
                    "create",
                    json!({
                        "title": title,
                        "automaticTitle": false,
                        "labels": [],
                        "tools": [GET, UPDATE, "SessionCreate", "SessionSend"],
                        "workspace": { "kind": "directory", "path": self.ws_path },
                        "backend": self.backend()
                    }),
                )
                .await;
            assert_eq!(created["kind"], "created", "{created}");
            created["session"]["id"]
                .as_str()
                .expect("session id")
                .to_owned()
        }

        async fn send(&self, session: &str, message: Value) -> Value {
            let mut input = json!({ "sessionId": session });
            match message {
                Value::String(_) => input["message"] = message,
                Value::Object(fields) => input.as_object_mut().expect("send input").extend(fields),
                other => panic!("unsupported send message: {other}"),
            }
            let sent = self.mutate("send", input).await;
            assert_eq!(sent["kind"], "queued", "{sent}");
            sent
        }

        async fn wait_done(&self, session: &str, sent: &Value) {
            let target = json!({ "kind": "message", "messageId": sent["messageId"] });
            for _ in 0..400 {
                let work = self
                    .query("work", json!({ "sessionId": session, "target": target }))
                    .await;
                if work["kind"] == "delivered" {
                    let state = work["execution"]["state"]["kind"].as_str().unwrap_or("");
                    if state == "completed" {
                        return;
                    }
                    assert!(
                        matches!(state, "admitted" | "running" | "waiting"),
                        "unexpected run state: {work}"
                    );
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("session {session} did not finish message");
        }

        async fn wait_quick_tools_confirmation(&self, session: &str) -> (String, Value) {
            for _ in 0..300 {
                let pending = self
                    .query("pendingInteractions", json!({ "sessionId": session }))
                    .await;
                if let Some(entry) = pending["entries"].as_array().and_then(|e| e.first()) {
                    assert_eq!(entry["kind"], "quick_tools_settings", "{entry}");
                    let request_id = entry["requestId"].as_str().expect("request id").to_owned();
                    let record = self
                        .query(
                            "interaction",
                            json!({ "sessionId": session, "requestId": request_id }),
                        )
                        .await;
                    return (request_id, record);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("quick_tools_settings interaction never appeared");
        }
    }

    #[tokio::test]
    async fn quick_tools_boundary_offline_noop_direct_apply_and_disconnect_cleanup() {
        tokio::time::timeout(Duration::from_secs(45), async {
            let script = Arc::new(Script::default());
            let mock = mock_ai(script.clone(), |_script, _req, n| async move {
                match n {
                    0 => tool_call("c1", GET, json!({})),
                    1 => reply("offline-get-done"),
                    2 => tool_call("c2", UPDATE, json!({ "toolsEnabled": true })),
                    3 => reply("offline-update-done"),
                    4 => tool_call("c3", GET, json!({})),
                    5 => reply("online-get-done"),
                    6 => tool_call("c4", UPDATE, json!({ "clipboardHistoryLimit": 100 })),
                    7 => reply("noop-done"),
                    8 => tool_call(
                        "c5",
                        UPDATE,
                        json!({
                            "expectedRevision": 2,
                            "toolsEnabled": true,
                            "screenshot": { "color": "#2A8FFF" }
                        }),
                    ),
                    9 => reply("direct-apply-done"),
                    10 => tool_call(
                        "c6-spawn",
                        "SessionCreate",
                        json!({
                            "title": "child-worker",
                            "tools": [GET, UPDATE]
                        }),
                    ),
                    11 => reply("child-created"),
                    12 => tool_call("c6-child-update", UPDATE, json!({ "toolsEnabled": false })),
                    13 => reply("child-denied-done"),
                    14 => tool_call("c7", GET, json!({})),
                    _ => reply("done"),
                }
            })
            .await;

            let fx = BoundaryFixture::open(
                mock,
                false,
                "danger_full_access",
                SandboxMode::DangerFullAccess,
            )
            .await;
            let session = fx.create_session("quicktools-ordinary").await;

            // 1. Offline get
            let s1 = fx.send(&session, json!("read quick tools")).await;
            fx.wait_done(&session, &s1).await;

            // 2. Offline update
            let s2 = fx.send(&session, json!("enable quick tools")).await;
            fx.wait_done(&session, &s2).await;

            // 3. Connect desktop & sync revision 2
            let mut desktop_prefs = QuickToolsPreferences::default();
            let (desktop_conn, mut stream) = fx
                .connect_desktop("desktop-macos-main", 1, &desktop_prefs)
                .await;
            desktop_prefs.clipboard_history_limit = ClipboardHistoryLimit::L100;
            let synced = fx
                .query(
                    "quickToolsSync",
                    json!({
                        "clientId": "desktop-macos-main",
                        "platform": "macos",
                        "revision": 2,
                        "settings": desktop_prefs,
                        "commands": [{
                            "key": "clipboard-history-ui/tool/clipboard",
                            "title": "Clipboard history",
                            "keywords": ["cb", "clipboard"]
                        }]
                    }),
                )
                .await;
            assert_eq!(synced["accepted"], true);

            let s3 = fx.send(&session, json!("read online quick tools")).await;
            fx.wait_done(&session, &s3).await;

            // 4. No-op update
            let s4 = fx.send(&session, json!("set limit 100 again")).await;
            fx.wait_done(&session, &s4).await;

            // 5. Ordinary Full Access direct apply
            let s5 = fx
                .send(&session, json!("enable tools and blue screenshot mark"))
                .await;
            let apply_event = stream.recv().await.expect("apply stream event");
            assert_eq!(apply_event["kind"], "apply", "{apply_event}");
            assert_eq!(apply_event["expectedRevision"], 2);
            let req_id = apply_event["requestId"].as_str().expect("requestId");
            desktop_prefs.tools_enabled = true;
            desktop_prefs.screenshot.color = ScreenshotInkColor::Blue;
            let ack = fx
                .query(
                    "quickToolsApplyResult",
                    json!({
                        "clientId": "desktop-macos-main",
                        "requestId": req_id,
                        "result": {
                            "status": "applied",
                            "revision": 3,
                            "settings": desktop_prefs,
                            "changes": apply_event["changes"]
                        }
                    }),
                )
                .await;
            assert_eq!(ack["accepted"], true);
            fx.wait_done(&session, &s5).await;

            // 6. Child/worker session must be denied
            let s6_spawn = fx.send(&session, json!("spawn child worker")).await;
            fx.wait_done(&session, &s6_spawn).await;
            let child_session = script
                .all()
                .await
                .iter()
                .rev()
                .find_map(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|output| output["session"]["id"].as_str().map(str::to_owned))
                .expect("child session id from SessionCreate");
            let s6_child = fx.send(&child_session, json!("turn off quick tools")).await;
            fx.wait_done(&child_session, &s6_child).await;

            // 7. Disconnect desktop -> snapshot immediately cleaned up
            drop(desktop_conn);
            drop(stream);
            tokio::time::sleep(Duration::from_millis(80)).await;
            let s7 = fx.send(&session, json!("read after disconnect")).await;
            fx.wait_done(&session, &s7).await;

            let results = script.all().await;
            assert_eq!(results.len(), 8, "captured results: {results:?}");

            let r0: Value = serde_json::from_str(&results[0]).expect("r0 json");
            assert_eq!(r0["available"], false);
            assert_eq!(r0["reason"], "no_desktop_client");

            assert!(
                results[1].contains("No Maka desktop app"),
                "offline update error: {}",
                results[1]
            );

            let r2: Value = serde_json::from_str(&results[2]).expect("r2 json");
            assert_eq!(r2["available"], true);
            assert_eq!(r2["revision"], 2);
            assert_eq!(r2["settings"]["clipboardHistoryLimit"], 100);

            let r3: Value = serde_json::from_str(&results[3]).expect("r3 json");
            assert_eq!(r3["status"], "unchanged");
            assert_eq!(r3["revision"], 2);

            let r4: Value = serde_json::from_str(&results[4]).expect("r4 json");
            assert_eq!(r4["status"], "updated");
            assert_eq!(r4["revision"], 3);
            assert_eq!(r4["settings"]["toolsEnabled"], true);
            assert_eq!(r4["settings"]["screenshot"]["color"], "#2A8FFF");

            assert!(
                results[6].contains("child or worker sessions"),
                "child denial: {}",
                results[6]
            );

            let r7: Value = serde_json::from_str(&results[7]).expect("r7 json");
            assert_eq!(r7["available"], false);
        })
        .await
        .expect("ordinary boundary test timed out");
    }

    #[tokio::test]
    async fn quick_tools_bot_always_confirms_and_handles_applied_rejected_conflict_shortcut_failed()
    {
        tokio::time::timeout(Duration::from_secs(45), async {
            let script = Arc::new(Script::default());
            let mock = mock_ai(script.clone(), |_script, _req, n| async move {
                match n {
                    0 => tool_call(
                        "b1",
                        UPDATE,
                        json!({
                            "toolsEnabled": true,
                            "commands": {
                                "clipboard-history-ui/tool/clipboard": { "alias": "clip" }
                            }
                        }),
                    ),
                    1 => reply("applied"),
                    2 => tool_call("b2", UPDATE, json!({ "clipboardHistoryLimit": 200 })),
                    3 => reply("rejected"),
                    4 => tool_call(
                        "b3",
                        UPDATE,
                        json!({ "screenshot": { "size": "large" } }),
                    ),
                    5 => reply("conflict"),
                    6 => tool_call(
                        "b4",
                        UPDATE,
                        json!({ "launcherShortcut": "cmd+shift+k" }),
                    ),
                    _ => reply("shortcut-failed"),
                }
            })
            .await;

            let fx = BoundaryFixture::open(mock, true, "danger_full_access", SandboxMode::DangerFullAccess).await;
            let bot_opened = fx
                .mutate(
                    "openBot",
                    json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
                )
                .await;
            assert_eq!(bot_opened["kind"], "opened", "{bot_opened}");
            let bot_session = bot_opened["sessionId"]
                .as_str()
                .expect("bot session id")
                .to_owned();

            let initial = QuickToolsPreferences::default();
            let (_cancel_desktop, _stream) = fx
                .connect_desktop("desktop-macos-bot", 1, &initial)
                .await;

            // Round-trip 1: Applied (MakaBot always requires confirmation even in DangerFullAccess)
            let sb1 = fx
                .send(
                    &bot_session,
                    json!({ "message": "enable quick tools and alias clip", "backend": fx.backend() }),
                )
                .await;
            let (req1, rec1) = fx.wait_quick_tools_confirmation(&bot_session).await;
            assert_eq!(rec1["request"]["expectedRevision"], 1);
            assert_eq!(rec1["request"]["clientId"], "desktop-macos-bot");
            assert_eq!(rec1["request"]["changes"].as_array().map(Vec::len), Some(2));

            let mut after1 = initial.clone();
            after1.tools_enabled = true;
            after1.commands.insert(
                "clipboard-history-ui/tool/clipboard".into(),
                QuickCommandChoice {
                    shortcut: None,
                    alias: Some("clip".into()),
                },
            );
            let resp1 = fx
                .mutate(
                    "respond",
                    json!({
                        "sessionId": bot_session,
                        "requestId": req1,
                        "answer": {
                            "kind": "quick_tools_settings",
                            "result": {
                                "status": "applied",
                                "revision": 2,
                                "settings": after1,
                                "changes": rec1["request"]["changes"]
                            }
                        }
                    }),
                )
                .await;
            assert_eq!(resp1["kind"], "recorded", "{resp1}");
            fx.wait_done(&bot_session, &sb1).await;

            // Round-trip 2: Rejected
            let sb2 = fx
                .send(
                    &bot_session,
                    json!({ "message": "set clipboard limit 200", "backend": fx.backend() }),
                )
                .await;
            let (req2, rec2) = fx.wait_quick_tools_confirmation(&bot_session).await;
            assert_eq!(rec2["request"]["expectedRevision"], 2);
            fx.mutate(
                "respond",
                json!({
                    "sessionId": bot_session,
                    "requestId": req2,
                    "answer": {
                        "kind": "quick_tools_settings",
                        "result": { "status": "rejected" }
                    }
                }),
            )
            .await;
            fx.wait_done(&bot_session, &sb2).await;

            // Round-trip 3: CAS conflict
            let sb3 = fx
                .send(
                    &bot_session,
                    json!({ "message": "make screenshot marks thick", "backend": fx.backend() }),
                )
                .await;
            let (req3, rec3) = fx.wait_quick_tools_confirmation(&bot_session).await;
            assert_eq!(rec3["request"]["expectedRevision"], 2);
            let mut conflicted = after1.clone();
            conflicted.screenshot.size = ScreenshotInkSize::Small;
            fx.mutate(
                "respond",
                json!({
                    "sessionId": bot_session,
                    "requestId": req3,
                    "answer": {
                        "kind": "quick_tools_settings",
                        "result": {
                            "status": "conflict",
                            "expectedRevision": 2,
                            "actualRevision": 3,
                            "settings": conflicted,
                            "conflictingFields": ["screenshot.size"]
                        }
                    }
                }),
            )
            .await;
            fx.wait_done(&bot_session, &sb3).await;

            // Round-trip 4: OS shortcut registration failure
            let sb4 = fx
                .send(
                    &bot_session,
                    json!({ "message": "bind launcher to cmd+shift+k", "backend": fx.backend() }),
                )
                .await;
            let (req4, rec4) = fx.wait_quick_tools_confirmation(&bot_session).await;
            assert_eq!(rec4["request"]["expectedRevision"], 3);
            fx.mutate(
                "respond",
                json!({
                    "sessionId": bot_session,
                    "requestId": req4,
                    "answer": {
                        "kind": "quick_tools_settings",
                        "result": {
                            "status": "shortcut_failed",
                            "revision": 3,
                            "settings": conflicted,
                            "failures": [QuickToolsShortcutFailure {
                                field: "launcherShortcut".into(),
                                shortcut: "cmd+shift+k".into(),
                                reason: QuickToolsShortcutFailureReason::TakenByAnotherApp,
                                detail: None,
                            }]
                        }
                    }
                }),
            )
            .await;
            fx.wait_done(&bot_session, &sb4).await;

            let results = script.all().await;
            assert_eq!(results.len(), 4, "captured bot results: {results:?}");

            let r1: Value = serde_json::from_str(&results[0]).expect("r1 json");
            assert_eq!(r1["status"], "updated");
            assert_eq!(r1["revision"], 2);

            let r2: Value = serde_json::from_str(&results[1]).expect("r2 json");
            assert_eq!(r2["status"], "rejected");

            let r3: Value = serde_json::from_str(&results[2]).expect("r3 json");
            assert_eq!(r3["status"], "conflict");
            assert_eq!(r3["expectedRevision"], 2);
            assert_eq!(r3["actualRevision"], 3);
            assert_eq!(r3["conflictingFields"], json!(["screenshot.size"]));

            let r4: Value = serde_json::from_str(&results[3]).expect("r4 json");
            assert_eq!(r4["status"], "shortcut_failed");
            assert_eq!(r4["failures"][0]["reason"], "taken_by_another_app");
            assert_eq!(r4["failures"][0]["shortcut"], "cmd+shift+k");
        })
        .await
        .expect("bot quick tools boundary test timed out");
    }

    #[tokio::test]
    async fn quick_tools_readonly_mode_denies_updates() {
        tokio::time::timeout(Duration::from_secs(30), async {
            let script = Arc::new(Script::default());
            let mock = mock_ai(script.clone(), |_script, _req, n| async move {
                match n {
                    0 => tool_call("ro1", UPDATE, json!({ "toolsEnabled": true })),
                    _ => reply("denied"),
                }
            })
            .await;

            let fx = BoundaryFixture::open(mock, false, "read_only", SandboxMode::ReadOnly).await;
            let (_cancel, _stream) = fx
                .connect_desktop("desktop-macos-ro", 1, &QuickToolsPreferences::default())
                .await;
            let session = fx.create_session("quicktools-ro").await;
            let sro = fx.send(&session, json!("enable quick tools")).await;
            fx.wait_done(&session, &sro).await;

            let results = script.all().await;
            assert_eq!(results.len(), 1);
            assert!(
                results[0].contains("read-only"),
                "read-only denial: {}",
                results[0]
            );
        })
        .await
        .expect("read-only boundary test timed out");
    }
}
