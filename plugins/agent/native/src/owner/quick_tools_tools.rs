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
//! subscription drops. Both direct updates and user-confirmed updates execute
//! through the same Host-authorized `quickToolsConnect` apply channel.

use crate::owner::{
    Owner,
    access::RunAccess,
    settings_tools::{
        SettingsMutationPolicy, prepare_mutation_policy_for, request_service_write_approval,
        verify_execution_policy_for,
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
            format_changes_summary, is_valid_client_id, validate_command_catalog,
        },
        validation,
    },
    tool_call::ToolRejection,
    tool_output::ToolSuccess,
    tools::{
        PreparationFuture, PreparedEffect, ToolCallContext, ToolDefinition, ToolError, ToolHandler,
        ToolNesting, ToolPreparer, ToolRegistration, ToolSemantics,
    },
};
use maka_capabilities::call::Scope;
use maka_host_runtime::application::Context;
use serde::{Deserialize, Serialize};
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

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuickToolsClientSummary {
    pub client_id: String,
    pub platform: QuickToolsPlatform,
    pub revision: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct QuickToolsClientSnapshot {
    pub client_id: String,
    pub platform: QuickToolsPlatform,
    pub revision: u64,
    pub settings: QuickToolsPreferences,
    pub commands: Vec<QuickToolCommandInfo>,
}

#[derive(Debug)]
pub(crate) enum TargetLookupError {
    Offline,
    NotFound {
        requested: String,
        connected: Vec<QuickToolsClientSummary>,
    },
    Ambiguous {
        connected: Vec<QuickToolsClientSummary>,
    },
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
            &input.commands,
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
            &input.commands,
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

    fn summaries(state: &RegistryState) -> Vec<QuickToolsClientSummary> {
        let mut items: Vec<_> = state
            .clients
            .iter()
            .map(|(id, entry)| {
                (
                    entry.updated_seq,
                    QuickToolsClientSummary {
                        client_id: id.clone(),
                        platform: entry.platform,
                        revision: entry.revision,
                    },
                )
            })
            .collect();
        items.sort_by_key(|a| std::cmp::Reverse(a.0));
        items.into_iter().map(|(_, summary)| summary).collect()
    }

    fn snapshot_entry(client_id: &str, entry: &ClientEntry) -> QuickToolsClientSnapshot {
        QuickToolsClientSnapshot {
            client_id: client_id.to_owned(),
            platform: entry.platform,
            revision: entry.revision,
            settings: entry.settings.clone(),
            commands: entry.commands.clone(),
        }
    }

    pub(crate) fn read_snapshot(
        &self,
        requested_client_id: Option<&str>,
    ) -> (
        Option<QuickToolsClientSnapshot>,
        Vec<QuickToolsClientSummary>,
    ) {
        let state = self.state.lock().expect("quick tools registry lock");
        let connected = Self::summaries(&state);
        let snapshot = match requested_client_id {
            Some(id) => state
                .clients
                .get(id)
                .map(|entry| Self::snapshot_entry(id, entry)),
            None => state
                .clients
                .iter()
                .max_by_key(|(_, entry)| entry.updated_seq)
                .map(|(id, entry)| Self::snapshot_entry(id, entry)),
        };
        (snapshot, connected)
    }

    /// Resolves a mutation target. Refuses silent routing when multiple desktop clients
    /// are online and no explicit `clientId` was provided.
    pub(crate) fn resolve_target(
        &self,
        requested_client_id: Option<&str>,
    ) -> Result<QuickToolsClientSnapshot, TargetLookupError> {
        let state = self.state.lock().expect("quick tools registry lock");
        if state.clients.is_empty() {
            return Err(TargetLookupError::Offline);
        }
        match requested_client_id {
            Some(id) => state
                .clients
                .get(id)
                .map(|entry| Self::snapshot_entry(id, entry))
                .ok_or_else(|| TargetLookupError::NotFound {
                    requested: id.to_owned(),
                    connected: Self::summaries(&state),
                }),
            None if state.clients.len() > 1 => Err(TargetLookupError::Ambiguous {
                connected: Self::summaries(&state),
            }),
            None => {
                let (id, entry) = state.clients.iter().next().expect("non-empty clients map");
                Ok(Self::snapshot_entry(id, entry))
            }
        }
    }

    pub(crate) fn dispatch_direct_apply(
        &self,
        client_id: &str,
        expected_revision: u64,
        expected_before: QuickToolsPreferences,
        changes: Vec<QuickToolsPreferenceChange>,
    ) -> Result<(String, oneshot::Receiver<QuickToolsSettingsAnswer>), String> {
        let request_id = format!("qt_apply_{}", Uuid::new_v4().simple());
        let (tx, rx) = oneshot::channel();
        let mut state = self.state.lock().expect("quick tools registry lock");
        let (connection_id, platform) = {
            let Some(entry) = state.clients.get(client_id) else {
                return Err(format!(
                    "Desktop client {client_id:?} is no longer connected. Reconnect or call QuickToolsSettingsGet and retry."
                ));
            };
            let event = QuickToolsClientEvent::Apply {
                request_id: request_id.clone(),
                expected_revision,
                expected_before,
                changes,
            };
            if entry.sender.send(event).is_err() {
                return Err(format!(
                    "Desktop client {client_id:?} disconnected before receiving the update."
                ));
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
        // Validate the reply against the pending client's platform BEFORE removing
        // the pending entry so a malformed reply cannot falsely drop the waiter.
        let platform = {
            let state = self.state.lock().expect("quick tools registry lock");
            let Some(pending) = state.pending_applies.get(&reply.request_id) else {
                return Ok(QuickToolsApplyAck { accepted: false });
            };
            if pending.client_id != reply.client_id {
                return Ok(QuickToolsApplyAck { accepted: false });
            }
            pending.platform
        };
        reply
            .result
            .validate_for_platform(platform)
            .map_err(str::to_owned)?;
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
        let _ = pending.tx.send(reply.result);
        Ok(QuickToolsApplyAck { accepted: true })
    }
}

fn validate_client_payload(
    client_id: &str,
    platform: QuickToolsPlatform,
    revision: u64,
    settings: &QuickToolsPreferences,
    commands: &[QuickToolCommandInfo],
) -> Result<(), String> {
    if !is_valid_client_id(client_id) {
        return Err("invalid clientId".into());
    }
    validation::revision(revision, false)?;
    settings.validate(platform)?;
    validate_command_catalog(commands)?;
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
                "description": "Optional desktop client identifier returned by QuickToolsSettingsGet. Required when multiple desktop clients are connected."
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
            "Read current whitelisted desktop Quick Tools settings (toolsEnabled, launcherShortcut, defaultInputSource, command shortcuts/aliases, clipboardHistoryLimit, quickQaSyncQuestions, and screenshot color/size/pictureBoxes) along with the client revision, connectedClients list, and available commands. Call this before answering questions about desktop Quick Tools settings instead of guessing. Returns available: false when no Maka desktop app is connected.",
            schema_for::<GetInput>(),
            ToolSemantics::Parallel,
        ),
        (
            UPDATE,
            "Update whitelisted desktop Quick Tools settings (toolsEnabled, launcherShortcut, defaultInputSource, per-command shortcut/alias patches, clipboardHistoryLimit, quickQaSyncQuestions, and screenshot color/size/pictureBoxes). ONLY call this tool when the user explicitly asks to change Quick Tools settings; never call during background automations, scheduled tasks, patrols, worker runs, messaging channels, or external/Room messages (which are denied). Rejects excluded fields such as screenshot.folder, file-search roots, dictation settings, usage history, and plugin enable/disable. Pass clientId explicitly when multiple desktop apps are connected. Changes are applied locally on the target desktop app with CAS conflict detection and OS shortcut registration rollback.",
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
                    let client_id = parse_get(input)?;
                    Ok(PreparedEffect::new(move |cancel| {
                        Box::pin(execute_get(owner, client_id, cancel))
                    }))
                }
                UPDATE => {
                    let confirmation_input = input.clone();
                    let request = parse_update_input(input).map_err(|message| {
                        ToolRejection::InvalidInput {
                            message: format!(
                                "Invalid QuickToolsSettingsUpdate arguments: {message}"
                            ),
                        }
                    })?;
                    prepare_update(
                        owner,
                        access,
                        request,
                        confirmation_input,
                        context,
                        cancellation,
                    )
                    .await
                }
                _ => Err(ToolRejection::Unavailable),
            }
        })
    }
}

pub(in crate::owner) fn parse_get(input: Value) -> Result<Option<String>, ToolRejection> {
    let parsed: GetInput =
        serde_json::from_value(input).map_err(|error| ToolRejection::InvalidInput {
            message: format!("Invalid QuickToolsSettingsGet arguments: {error}"),
        })?;
    if let Some(id) = &parsed.client_id
        && !is_valid_client_id(id)
    {
        return Err(ToolRejection::InvalidInput {
            message: "Invalid QuickToolsSettingsGet arguments: invalid clientId".into(),
        });
    }
    Ok(parsed.client_id)
}
pub(in crate::owner) async fn execute_get(
    owner: Arc<Owner>,
    client_id: Option<String>,
    cancellation: CancellationToken,
) -> Result<ToolSuccess, ToolError> {
    if cancellation.is_cancelled() {
        return Err(ToolError::Failed("QuickToolsSettingsGet cancelled".into()));
    }
    let (snapshot, connected_clients) = owner.quick_tools.read_snapshot(client_id.as_deref());
    let Some(snapshot) = snapshot else {
        if let Some(requested) = client_id
            && !connected_clients.is_empty()
        {
            return Ok(ToolSuccess::from(json!({
                "available": false,
                "reason": "client_not_found",
                "requestedClientId": requested,
                "connectedClients": connected_clients,
                "message": format!("Desktop client {requested:?} is not currently connected. Choose one of the connectedClients."),
            })));
        }
        return Ok(ToolSuccess::from(json!({
            "available": false,
            "reason": "no_desktop_client",
            "connectedClients": [],
            "message": OFFLINE_MESSAGE,
        })));
    };
    let multiple = connected_clients.len() > 1;
    Ok(ToolSuccess::from(json!({
        "available": true,
        "clientId": snapshot.client_id,
        "platform": snapshot.platform,
        "revision": snapshot.revision,
        "settings": snapshot.settings,
        "commands": snapshot.commands,
        "connectedClients": connected_clients,
        "multipleDesktopClients": multiple,
    })))
}

fn format_answer_result(
    owner: &Owner,
    client_id: &str,
    platform: QuickToolsPlatform,
    answer: QuickToolsSettingsAnswer,
) -> Result<ToolSuccess, ToolError> {
    match answer {
        QuickToolsSettingsAnswer::Applied {
            revision,
            settings,
            changes,
        } => {
            owner
                .quick_tools
                .record_observed_state(client_id, revision, settings.clone());
            Ok(ToolSuccess::from(json!({
                "status": "updated",
                "clientId": client_id,
                "platform": platform,
                "revision": revision,
                "settings": settings,
                "changes": changes,
            })))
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
            Ok(ToolSuccess::from(json!({
                "status": "conflict",
                "clientId": client_id,
                "platform": platform,
                "expectedRevision": expected_revision,
                "actualRevision": actual_revision,
                "conflictingFields": conflicting_fields,
                "settings": settings,
                "message": "Quick tools settings changed on the desktop client before confirmation. No changes were written. Review the latest settings and ask the user to confirm again.",
            })))
        }
        QuickToolsSettingsAnswer::ShortcutFailed {
            revision,
            settings,
            failures,
        } => {
            owner
                .quick_tools
                .record_observed_state(client_id, revision, settings.clone());
            Ok(ToolSuccess::from(json!({
                "status": "shortcut_failed",
                "clientId": client_id,
                "platform": platform,
                "revision": revision,
                "settings": settings,
                "failures": failures,
                "message": "One or more global shortcuts could not be registered by the operating system. Failed shortcuts were rolled back.",
            })))
        }
        QuickToolsSettingsAnswer::Failed { message } => Err(ToolError::Failed(format!(
            "Failed to apply quick tools settings on desktop client: {message}"
        ))),
    }
}

async fn execute_desktop_apply(
    owner: &Owner,
    snapshot: QuickToolsClientSnapshot,
    cas_revision: u64,
    changes: Vec<QuickToolsPreferenceChange>,
    cancel: &CancellationToken,
) -> Result<ToolSuccess, ToolError> {
    let client_id = snapshot.client_id.as_str();
    let platform = snapshot.platform;
    let (request_id, rx) = owner
        .quick_tools
        .dispatch_direct_apply(client_id, cas_revision, snapshot.settings, changes)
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
    format_answer_result(owner, client_id, platform, answer)
}

async fn prepare_update(
    owner: Arc<Owner>,
    access: Arc<RunAccess>,
    request: UpdateRequest,
    confirmation_input: Value,
    context: ToolCallContext,
    cancellation: CancellationToken,
) -> Result<PreparedEffect, ToolRejection> {
    let policy = prepare_mutation_policy_for(&owner, &access, &context, POLICY_SUBJECT)
        .await
        .map_err(|message| ToolRejection::PreparationFailed { message })?;
    if let SettingsMutationPolicy::Denied(message) = policy {
        return Err(ToolRejection::PolicyDenied { message });
    }

    let snapshot = match owner
        .quick_tools
        .resolve_target(request.client_id.as_deref())
    {
        Ok(snapshot) => snapshot,
        Err(TargetLookupError::Offline) => {
            return Ok(PreparedEffect::new(move |_| {
                Box::pin(async move { Err(ToolError::Failed(OFFLINE_MESSAGE.into())) })
            }));
        }
        Err(TargetLookupError::NotFound {
            requested,
            connected,
        }) => {
            let ids: Vec<String> = connected.into_iter().map(|c| c.client_id).collect();
            return Ok(PreparedEffect::new(move |_| {
                Box::pin(async move {
                    Err(ToolError::Failed(format!(
                        "Desktop client {requested:?} is not connected. Connected clients: {}. Call QuickToolsSettingsGet and retry with an online clientId.",
                        ids.join(", ")
                    )))
                })
            }));
        }
        Err(TargetLookupError::Ambiguous { connected }) => {
            let ids: Vec<String> = connected.into_iter().map(|c| c.client_id).collect();
            return Ok(PreparedEffect::new(move |_| {
                Box::pin(async move {
                    Err(ToolError::Failed(format!(
                        "Multiple desktop apps are connected ({}). Pass clientId explicitly from QuickToolsSettingsGet to choose the target computer.",
                        ids.join(", ")
                    )))
                })
            }));
        }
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
    let method = format_changes_summary(&changes);
    let binding = format!("quick_tools:update:{cas_revision}:{}", snapshot.client_id);
    let approval = request_service_write_approval(
        &access,
        &policy,
        &context,
        UPDATE,
        "quick_tools",
        &method,
        &binding,
        &confirmation_input,
        &cancellation,
    )
    .await?;
    let require_approval = matches!(policy, SettingsMutationPolicy::RequireApproval);
    let approved = approval.is_some();
    let prepared = PreparedEffect::new(move |cancel| {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(ToolError::Failed(
                    "QuickToolsSettingsUpdate cancelled".into(),
                ));
            }
            verify_execution_policy_for(
                &owner,
                &access,
                require_approval,
                approved,
                POLICY_SUBJECT,
            )
            .await?;
            execute_desktop_apply(&owner, snapshot, cas_revision, changes, &cancel).await
        })
    });
    Ok(match approval {
        Some(id) => prepared.requiring_approval(id),
        None => prepared,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::owner::settings_test_support::*;
    use maka_agent_facts::{
        configuration::quick_tools::{
            ClipboardHistoryLimit, QuickCommandChoice, QuickToolsShortcutFailure,
            QuickToolsShortcutFailureReason, ScreenshotInkColor, ScreenshotInkSize,
        },
        execution::SandboxMode,
    };

    #[tokio::test]
    async fn registry_connect_sync_disconnect_validation_order_and_multi_client() {
        let registry = Arc::new(QuickToolsRegistry::default());
        assert!(matches!(
            registry.resolve_target(None),
            Err(TargetLookupError::Offline)
        ));

        // Oversized or blank-title command catalog rejected.
        assert!(
            registry
                .connect(QuickToolsConnect {
                    client_id: "desktop-bad".into(),
                    platform: QuickToolsPlatform::Macos,
                    revision: 1,
                    settings: QuickToolsPreferences::default(),
                    commands: vec![QuickToolCommandInfo {
                        key: "clip/tool/cb".into(),
                        title: "   ".into(),
                        keywords: vec![],
                    }],
                })
                .is_err()
        );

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

        let updated = QuickToolsPreferences {
            clipboard_history_limit: ClipboardHistoryLimit::L100,
            ..Default::default()
        };
        assert!(
            registry
                .sync(QuickToolsSync {
                    client_id: "desktop-macos-1".into(),
                    platform: QuickToolsPlatform::Macos,
                    revision: 2,
                    settings: updated.clone(),
                    commands: vec![],
                })
                .expect("sync 2")
                .accepted
        );
        assert!(
            !registry
                .sync(QuickToolsSync {
                    client_id: "desktop-macos-1".into(),
                    platform: QuickToolsPlatform::Macos,
                    revision: 1,
                    settings: QuickToolsPreferences::default(),
                    commands: vec![],
                })
                .expect("stale sync")
                .accepted
        );

        // Second connected desktop triggers Ambiguous unless clientId is explicit.
        let (guard_other, _rx_other) = registry
            .connect(QuickToolsConnect {
                client_id: "desktop-windows-2".into(),
                platform: QuickToolsPlatform::Windows,
                revision: 1,
                settings: QuickToolsPreferences::default(),
                commands: vec![],
            })
            .expect("connect 2");
        assert!(matches!(
            registry.resolve_target(None),
            Err(TargetLookupError::Ambiguous { ref connected }) if connected.len() == 2
        ));
        assert_eq!(
            registry
                .resolve_target(Some("desktop-macos-1"))
                .expect("explicit target")
                .revision,
            2
        );
        drop(guard_other);

        // Reconnect supersedes old connection; dropping old guard must not remove new entry.
        let (guard2, _rx2) = registry
            .connect(QuickToolsConnect {
                client_id: "desktop-macos-1".into(),
                platform: QuickToolsPlatform::Macos,
                revision: 3,
                settings: updated.clone(),
                commands: vec![],
            })
            .expect("reconnect");
        drop(guard1);
        assert_eq!(
            registry
                .resolve_target(Some("desktop-macos-1"))
                .expect("survives old drop")
                .revision,
            3
        );

        // Invalid complete_direct_apply reply must fail validation WITHOUT dropping the waiter.
        let (req_id, apply_rx) = registry
            .dispatch_direct_apply(
                "desktop-macos-1",
                3,
                updated.clone(),
                vec![QuickToolsPreferenceChange {
                    field: "toolsEnabled".into(),
                    before: json!(false),
                    after: json!(true),
                }],
            )
            .expect("dispatch");
        let invalid_settings = QuickToolsPreferences {
            launcher_shortcut: "cmd+q".into(),
            ..updated.clone()
        };
        assert!(
            registry
                .complete_direct_apply(QuickToolsApplyReply {
                    client_id: "desktop-macos-1".into(),
                    request_id: req_id.clone(),
                    result: QuickToolsSettingsAnswer::Applied {
                        revision: 4,
                        settings: invalid_settings,
                        changes: vec![QuickToolsPreferenceChange {
                            field: "toolsEnabled".into(),
                            before: json!(false),
                            after: json!(true),
                        }],
                    },
                })
                .is_err()
        );
        let valid_after = QuickToolsPreferences {
            tools_enabled: true,
            ..updated
        };
        assert!(
            registry
                .complete_direct_apply(QuickToolsApplyReply {
                    client_id: "desktop-macos-1".into(),
                    request_id: req_id,
                    result: QuickToolsSettingsAnswer::Applied {
                        revision: 4,
                        settings: valid_after,
                        changes: vec![QuickToolsPreferenceChange {
                            field: "toolsEnabled".into(),
                            before: json!(false),
                            after: json!(true),
                        }],
                    },
                })
                .expect("valid follow-up reply succeeds")
                .accepted
        );
        assert!(matches!(
            apply_rx.await,
            Ok(QuickToolsSettingsAnswer::Applied { revision: 4, .. })
        ));

        drop(guard2);
        assert!(matches!(
            registry.resolve_target(None),
            Err(TargetLookupError::Offline)
        ));
    }

    #[tokio::test]
    async fn quick_tools_boundary_offline_multi_desktop_noop_direct_apply_and_disconnect() {
        tokio::time::timeout(Duration::from_secs(45), async {
            let script = Arc::new(Script::default());
            let mock = mock_ai(script.clone(), |_script, _req, n| async move {
                match n {
                    0 => tool_call("c1".into(), GET, json!({})),
                    1 => reply("offline-get"),
                    2 => tool_call("c2".into(), UPDATE, json!({ "toolsEnabled": true })),
                    3 => reply("offline-update"),
                    4 => tool_call("c3".into(), GET, json!({})),
                    5 => reply("multi-get"),
                    6 => tool_call("c4".into(), UPDATE, json!({ "toolsEnabled": true })),
                    7 => reply("ambiguous-update"),
                    8 => tool_call(
                        "c5".into(),
                        UPDATE,
                        json!({
                            "clientId": "desktop-macos-1",
                            "clipboardHistoryLimit": 100
                        }),
                    ),
                    9 => reply("noop"),
                    10 => tool_call(
                        "c6".into(),
                        UPDATE,
                        json!({
                            "clientId": "desktop-macos-1",
                            "expectedRevision": 2,
                            "toolsEnabled": true,
                            "screenshot": { "color": "#2A8FFF" }
                        }),
                    ),
                    11 => reply("direct-apply"),
                    12 => tool_call(
                        "c7-spawn".into(),
                        "SessionCreate",
                        json!({ "title": "child-worker", "tools": [GET, UPDATE] }),
                    ),
                    13 => reply("child-created"),
                    14 => tool_call(
                        "c7-child".into(),
                        UPDATE,
                        json!({ "clientId": "desktop-macos-1", "toolsEnabled": false }),
                    ),
                    15 => reply("child-denied"),
                    16 => tool_call("c8".into(), GET, json!({})),
                    _ => reply("done"),
                }
            })
            .await;

            let fx = Boundary::open_with(
                mock,
                false,
                "danger_full_access",
                Some(SandboxMode::DangerFullAccess),
            )
            .await;
            let session = fx
                .create_session_with_tools(
                    "quicktools-ordinary",
                    &[GET, UPDATE, "SessionCreate", "SessionSend"],
                )
                .await;

            // 1-2. Offline get & update
            let s1 = fx.send(&session, json!("read offline")).await;
            fx.wait_done(&session, &s1).await;
            let s2 = fx.send(&session, json!("update offline")).await;
            fx.wait_done(&session, &s2).await;

            // 3. Connect TWO desktops to test explicit multi-desktop routing
            let mut prefs1 = QuickToolsPreferences::default();
            let (conn1, mut stream1) = fx.connect_desktop("desktop-macos-1", 1, &prefs1).await;
            prefs1.clipboard_history_limit = ClipboardHistoryLimit::L100;
            let synced = fx
                .query(
                    "quickToolsSync",
                    json!({
                        "clientId": "desktop-macos-1",
                        "platform": "macos",
                        "revision": 2,
                        "settings": prefs1,
                        "commands": [{
                            "key": "clipboard-history-ui/tool/clipboard",
                            "title": "Clipboard history",
                            "keywords": ["cb", "clipboard"]
                        }]
                    }),
                )
                .await;
            assert_eq!(synced["accepted"], true);
            let (conn2, _stream2) = fx
                .connect_desktop("desktop-macos-2", 1, &QuickToolsPreferences::default())
                .await;

            let s3 = fx.send(&session, json!("read multi")).await;
            fx.wait_done(&session, &s3).await;

            // 4. Ambiguous update without clientId rejected cleanly
            let s4 = fx.send(&session, json!("ambiguous update")).await;
            fx.wait_done(&session, &s4).await;

            // 5. Explicit clientId no-op update -> unchanged
            let s5 = fx.send(&session, json!("noop")).await;
            fx.wait_done(&session, &s5).await;

            // 6. Explicit clientId Full Access direct apply -> dispatched to desktop-macos-1
            let s6 = fx.send(&session, json!("direct apply")).await;
            let apply_event = stream1
                .recv()
                .await
                .expect("apply event on desktop-macos-1");
            assert_eq!(apply_event["kind"], "apply", "{apply_event}");
            assert_eq!(apply_event["expectedRevision"], 2);
            let req_id = apply_event["requestId"].as_str().expect("requestId");
            prefs1.tools_enabled = true;
            prefs1.screenshot.color = ScreenshotInkColor::Blue;
            let ack = fx
                .query(
                    "quickToolsApplyResult",
                    json!({
                        "clientId": "desktop-macos-1",
                        "requestId": req_id,
                        "result": {
                            "status": "applied",
                            "revision": 3,
                            "settings": prefs1,
                            "changes": apply_event["changes"]
                        }
                    }),
                )
                .await;
            assert_eq!(ack["accepted"], true);
            fx.wait_done(&session, &s6).await;

            // 7. Child/worker session denied
            let s7 = fx.send(&session, json!("spawn child")).await;
            fx.wait_done(&session, &s7).await;
            let child_session = script
                .all()
                .await
                .iter()
                .rev()
                .find_map(|raw| serde_json::from_str::<Value>(raw).ok())
                .and_then(|output| output["session"]["id"].as_str().map(str::to_owned))
                .expect("child session id");
            let s7c = fx.send(&child_session, json!("child update")).await;
            fx.wait_done(&child_session, &s7c).await;

            // 8. Disconnect both desktops -> offline again
            drop(conn1);
            drop(stream1);
            drop(conn2);
            tokio::time::sleep(Duration::from_millis(80)).await;
            let s8 = fx.send(&session, json!("read after disconnect")).await;
            fx.wait_done(&session, &s8).await;

            let results = script.all().await;
            assert_eq!(results.len(), 9, "captured results: {results:?}");

            let r0: Value = serde_json::from_str(&results[0]).expect("r0");
            assert_eq!(r0["available"], false);
            assert!(results[1].contains("No Maka desktop app"));

            let r2: Value = serde_json::from_str(&results[2]).expect("r2");
            assert_eq!(r2["available"], true);
            assert_eq!(r2["multipleDesktopClients"], true);
            assert_eq!(r2["connectedClients"].as_array().map(Vec::len), Some(2));

            assert!(
                results[3].contains("Multiple desktop apps are connected"),
                "ambiguous error: {}",
                results[3]
            );

            let r4: Value = serde_json::from_str(&results[4]).expect("r4");
            assert_eq!(r4["status"], "unchanged");

            let r5: Value = serde_json::from_str(&results[5]).expect("r5");
            assert_eq!(r5["status"], "updated");
            assert_eq!(r5["revision"], 3);
            assert_eq!(r5["settings"]["screenshot"]["color"], "#2A8FFF");

            assert!(results[7].contains("child or worker sessions"));

            let r8: Value = serde_json::from_str(&results[8]).expect("r8");
            assert_eq!(r8["available"], false);
        })
        .await
        .expect("ordinary boundary test timed out");
    }

    #[tokio::test]
    async fn quick_tools_baka_always_confirms_via_single_write_path_and_handles_all_outcomes() {
        tokio::time::timeout(Duration::from_secs(45), async {
            let script = Arc::new(Script::default());
            let mock = mock_ai(script.clone(), |_script, _req, n| async move {
                match n {
                    0 => tool_call(
                        "b1".into(),
                        UPDATE,
                        json!({
                            "toolsEnabled": true,
                            "commands": {
                                "clipboard-history-ui/tool/clipboard": { "alias": "clip" }
                            }
                        }),
                    ),
                    1 => tool_call(
                        "s1".into(),
                        crate::owner::baka::SLEEP,
                        json!({ "reply": { "messageId": "m1", "messages": [{ "text": "applied" }] } }),
                    ),
                    2 => tool_call("b2".into(), UPDATE, json!({ "clipboardHistoryLimit": 200 })),
                    3 => tool_call(
                        "s2".into(),
                        crate::owner::baka::SLEEP,
                        json!({ "reply": { "messageId": "m2", "messages": [{ "text": "rejected" }] } }),
                    ),
                    4 => tool_call(
                        "b3".into(),
                        UPDATE,
                        json!({ "screenshot": { "size": "large" } }),
                    ),
                    5 => tool_call(
                        "s3".into(),
                        crate::owner::baka::SLEEP,
                        json!({ "reply": { "messageId": "m3", "messages": [{ "text": "conflict" }] } }),
                    ),
                    6 => tool_call(
                        "b4".into(),
                        UPDATE,
                        json!({ "launcherShortcut": "cmd+shift+k" }),
                    ),
                    7 => tool_call(
                        "s4".into(),
                        crate::owner::baka::SLEEP,
                        json!({ "reply": { "messageId": "m4", "messages": [{ "text": "shortcut-failed" }] } }),
                    ),
                    8 => tool_call("b5".into(), UPDATE, json!({ "quickQaSyncQuestions": true })),
                    _ => tool_call(
                        "s5".into(),
                        crate::owner::baka::SLEEP,
                        json!({ "reply": { "messageId": "m5", "messages": [{ "text": "apply-failed" }] } }),
                    ),
                }
            })
            .await;

            let fx = Boundary::open_with(
                mock,
                true,
                "danger_full_access",
                Some(SandboxMode::DangerFullAccess),
            )
            .await;
            let baka_opened = fx
                .mutate(
                    "openBaka",
                    json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
                )
                .await;
            assert_eq!(baka_opened["kind"], "opened", "{baka_opened}");
            let baka_session = baka_opened["sessionId"]
                .as_str()
                .expect("baka session id")
                .to_owned();

            let initial = QuickToolsPreferences::default();
            let (_conn, mut stream) = fx.connect_desktop("desktop-macos-baka", 1, &initial).await;

            // Round-trip 1: ServiceApproval Allow -> Host dispatches Apply over quickToolsConnect -> Applied
            let sb1 = fx
                .send(
                    &baka_session,
                    json!({ "message": "enable and alias clip", "backend": fx.backend() }),
                )
                .await;
            let (req1, rec1) = fx.service_approval_record(&baka_session).await;
            assert_eq!(rec1["request"]["kind"], "service_approval");
            assert_eq!(rec1["request"]["service"], "quick_tools");
            assert_eq!(rec1["request"]["toolName"], UPDATE);
            assert_eq!(
                rec1["request"]["binding"],
                "quick_tools:update:1:desktop-macos-baka"
            );
            let method1 = rec1["request"]["method"].as_str().expect("method1");
            assert!(method1.contains("toolsEnabled: false -> true"), "{method1}");
            assert!(
                method1.contains(
                    r#"commands.clipboard-history-ui/tool/clipboard.alias: null -> "clip""#
                ),
                "{method1}"
            );

            fx.respond(&baka_session, &req1, "allow").await;

            let ev1 = stream.recv().await.expect("apply after allow");
            assert_eq!(ev1["kind"], "apply", "{ev1}");
            let mut after1 = initial.clone();
            after1.tools_enabled = true;
            after1.commands.insert(
                "clipboard-history-ui/tool/clipboard".into(),
                QuickCommandChoice {
                    shortcut: None,
                    alias: Some("clip".into()),
                },
            );
            fx.query(
                "quickToolsApplyResult",
                json!({
                    "clientId": "desktop-macos-baka",
                    "requestId": ev1["requestId"],
                    "result": {
                        "status": "applied",
                        "revision": 2,
                        "settings": after1,
                        "changes": ev1["changes"]
                    }
                }),
            )
            .await;
            fx.wait_done(&baka_session, &sb1).await;

            // Round-trip 2: ServiceApproval Deny -> NO Apply sent over quickToolsConnect
            let sb2 = fx
                .send(
                    &baka_session,
                    json!({ "message": "set limit 200", "backend": fx.backend() }),
                )
                .await;
            let (req2, rec2) = fx.service_approval_record(&baka_session).await;
            assert_eq!(
                rec2["request"]["binding"],
                "quick_tools:update:2:desktop-macos-baka"
            );
            fx.respond(&baka_session, &req2, "deny").await;
            fx.wait_done(&baka_session, &sb2).await;

            // Round-trip 3: Allow -> Host dispatches Apply -> Desktop reports CAS conflict
            let sb3 = fx
                .send(
                    &baka_session,
                    json!({ "message": "thick screenshot line", "backend": fx.backend() }),
                )
                .await;
            let (req3, rec3) = fx.service_approval_record(&baka_session).await;
            assert_eq!(
                rec3["request"]["binding"],
                "quick_tools:update:2:desktop-macos-baka"
            );
            fx.respond(&baka_session, &req3, "allow").await;
            let ev3 = stream.recv().await.expect("apply for conflict");
            let mut conflicted = after1.clone();
            conflicted.screenshot.size = ScreenshotInkSize::Small;
            fx.query(
                "quickToolsApplyResult",
                json!({
                    "clientId": "desktop-macos-baka",
                    "requestId": ev3["requestId"],
                    "result": {
                        "status": "conflict",
                        "expectedRevision": 2,
                        "actualRevision": 3,
                        "settings": conflicted,
                        "conflictingFields": ["screenshot.size"]
                    }
                }),
            )
            .await;
            fx.wait_done(&baka_session, &sb3).await;

            // Round-trip 4: Allow -> Host dispatches Apply -> Desktop reports ShortcutFailed
            let sb4 = fx
                .send(
                    &baka_session,
                    json!({ "message": "bind cmd+shift+k", "backend": fx.backend() }),
                )
                .await;
            let (req4, rec4) = fx.service_approval_record(&baka_session).await;
            assert_eq!(
                rec4["request"]["binding"],
                "quick_tools:update:3:desktop-macos-baka"
            );
            fx.respond(&baka_session, &req4, "allow").await;
            let ev4 = stream.recv().await.expect("apply for shortcut failure");
            fx.query(
                "quickToolsApplyResult",
                json!({
                    "clientId": "desktop-macos-baka",
                    "requestId": ev4["requestId"],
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
                }),
            )
            .await;
            fx.wait_done(&baka_session, &sb4).await;

            // Round-trip 5: Allow -> Host dispatches Apply -> Desktop reports Failed (immediate wakeup, no 15s timeout)
            let sb5 = fx
                .send(
                    &baka_session,
                    json!({ "message": "enable sync questions", "backend": fx.backend() }),
                )
                .await;
            let (req5, rec5) = fx.service_approval_record(&baka_session).await;
            assert_eq!(
                rec5["request"]["binding"],
                "quick_tools:update:3:desktop-macos-baka"
            );
            fx.respond(&baka_session, &req5, "allow").await;
            let ev5 = stream.recv().await.expect("apply for local failure");
            let started_fail = std::time::Instant::now();
            fx.query(
                "quickToolsApplyResult",
                json!({
                    "clientId": "desktop-macos-baka",
                    "requestId": ev5["requestId"],
                    "result": {
                        "status": "failed",
                        "message": "Storage disk full"
                    }
                }),
            )
            .await;
            fx.wait_done(&baka_session, &sb5).await;
            assert!(
                started_fail.elapsed() < Duration::from_secs(5),
                "Failed reply must wake Host immediately without hitting DIRECT_APPLY_TIMEOUT"
            );

            let results = script.all().await;
            assert_eq!(results.len(), 5, "captured baka results: {results:?}");

            let r1: Value = serde_json::from_str(&results[0]).expect("r1");
            assert_eq!(r1["status"], "updated");
            assert_eq!(r1["revision"], 2);

            assert!(
                results[1].to_lowercase().contains("denied")
                    || results[1].to_lowercase().contains("rejected"),
                "unexpected deny result: {}",
                results[1]
            );

            let r3: Value = serde_json::from_str(&results[2]).expect("r3");
            assert_eq!(r3["status"], "conflict");
            assert_eq!(r3["actualRevision"], 3);
            assert_eq!(r3["conflictingFields"], json!(["screenshot.size"]));

            let r4: Value = serde_json::from_str(&results[3]).expect("r4");
            assert_eq!(r4["status"], "shortcut_failed");
            assert_eq!(r4["failures"][0]["reason"], "taken_by_another_app");

            assert!(
                results[4].contains("Storage disk full"),
                "unexpected failed apply result: {}",
                results[4]
            );
        })
        .await
        .expect("baka quick tools boundary test timed out");
    }

    #[tokio::test]
    async fn quick_tools_readonly_mode_denies_updates() {
        tokio::time::timeout(Duration::from_secs(30), async {
            let script = Arc::new(Script::default());
            let mock = mock_ai(script.clone(), |_script, _req, n| async move {
                match n {
                    0 => tool_call("ro1".into(), UPDATE, json!({ "toolsEnabled": true })),
                    _ => reply("denied"),
                }
            })
            .await;

            let fx =
                Boundary::open_with(mock, false, "read_only", Some(SandboxMode::ReadOnly)).await;
            let (_conn, _stream) = fx
                .connect_desktop("desktop-macos-ro", 1, &QuickToolsPreferences::default())
                .await;
            let session = fx
                .create_session_with_tools("quicktools-ro", &[GET, UPDATE])
                .await;
            let sro = fx.send(&session, json!("enable quick tools")).await;
            fx.wait_done(&session, &sro).await;

            let results = script.all().await;
            assert_eq!(results.len(), 1);
            assert!(results[0].contains("read-only"), "{}", results[0]);
        })
        .await
        .expect("read-only boundary test timed out");
    }
}
