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

//! Bot mode: one persistent Session per installation. The model reaches its user
//! only through `SendUser`; recorded messages form a Host-owned outbox kept apart
//! from Run state, so a crash neither loses nor repeats a recorded message.
//!
//! The registered Bot record is the only source of Bot identity. Tool grants,
//! recovery and `SendUser` all consult it, so forks and Sessions derived from the
//! Bot are ordinary Sessions.
use super::*;
use maka_agent_facts::{
    tool_call::ToolRejection,
    tool_output::{DurableToolProjection, ToolOutput, ToolSuccess},
    tools::*,
};
use maka_plugin_core::storage::{Data, Mutation, Namespace, Scan, Store, StoreError};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock, Weak};

pub(super) const SEND_USER: &str = "SendUser";
/// Update or silently dismiss an open Bot choice card without sending a chat message.
pub(super) const CHOICE_STATUS: &str = "ChoiceStatus";
/// Ends the Turn and waits for events; it has no duration.
pub(super) const SLEEP: &str = "sleep";
pub(super) const COORDINATION_TOOLS: &[&str] = &[
    "ScheduledTask",
    "DiscoveryMemory",
    "CreateGoal",
    "GetGoal",
    "GoalStatus",
    "Recall",
    "RecallMaterial",
    "RecallMore",
    "RememberConversation",
    "RequestMemoryExtraction",
    "NoteSearch",
    "NoteRead",
    "NotePatch",
    "todo_read",
    "todo_write",
    "Skill",
    "SkillSearch",
    "ModelList",
    "AgentRole",
    "SessionList",
    "SessionRead",
    "SessionCreate",
    "SessionSend",
    "SessionRespond",
    "SessionStop",
    "SessionManage",
    "Read",
    super::video_view::NAME,
    settings_tools::GET,
    settings_tools::UPDATE,
    super::quick_tools_tools::GET,
    super::quick_tools_tools::UPDATE,
];
const PAGE: usize = 100;
const RECORD_KEY: &str = "bot";

#[derive(Default)]
pub(super) struct Registration {
    revision: Option<u64>,
    session: Option<String>,
}
type StorageRecords = Vec<maka_plugin_core::storage::Record>;

impl Registration {
    pub(super) fn from_record(
        record: maka_plugin_core::storage::Record,
    ) -> Result<Self, maka_event_log::StoreError> {
        let current: Option<Record> = record
            .data
            .value()
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        Ok(Self {
            revision: Some(record.revision),
            session: current.map(|record| record.session_id),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    session_id: String,
}
fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Head {
    through: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    discovery_link: Option<BotDiscoveryLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choice_resolution: Option<BotChoiceResolutionUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    choice_resolutions: Vec<BotChoiceResolutionUpdate>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    choice_update_revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    choice_updates: Vec<BotChoiceUpdate>,
}

impl Head {
    pub(super) fn push_choice_update(
        &mut self,
        sequence: u64,
        turn_id: Option<String>,
        choices: BotChoicePrompt,
    ) -> u64 {
        let base = self
            .choice_update_revision
            .max(self.choice_updates.last().map_or(0, |u| u.revision));
        let next_revision = base + 1;
        self.choice_update_revision = next_revision;
        self.choice_updates.push(BotChoiceUpdate {
            revision: next_revision,
            sequence,
            turn_id,
            choices,
        });
        if self.choice_updates.len() > choices::BOT_CHOICE_RESOLUTION_HISTORY_LIMIT {
            let overflow = self.choice_updates.len() - choices::BOT_CHOICE_RESOLUTION_HISTORY_LIMIT;
            self.choice_updates.drain(..overflow);
        }
        next_revision
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct OpenChoicesIndex {
    #[serde(default)]
    pub items: Vec<BotOpenChoice>,
}

/// One `SendUser` call. Calls are never evicted, so a reused `messageId` is always
/// recognized.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Call {
    message_id: String,
    fingerprint: String,
    first: u64,
    count: u64,
    #[serde(default)]
    proactive: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    updated_choices: u64,
}

pub(super) fn is_proactive_message_origin(
    origin: Option<&maka_agent_facts::message::MessageOrigin>,
) -> bool {
    use maka_agent_facts::message::MessageOrigin;
    matches!(
        origin,
        Some(
            MessageOrigin::BotWorker { .. }
                | MessageOrigin::SessionCompletion { .. }
                | MessageOrigin::Automation { .. }
                | MessageOrigin::Goal { .. }
                | MessageOrigin::DiscoveryReport { .. }
        )
    )
}

pub(super) enum Appended {
    Recorded { count: u64, updated_choices: u64 },
    Duplicate { count: u64, updated_choices: u64 },
}

struct AppendBotOutbox {
    storage: Arc<maka_host_runtime::storage::Storage>,
    changed: tokio::sync::watch::Sender<()>,
    writer: maka_event_log::root_store::DataWriter,
    artifacts: maka_agent_state::artifacts::ArtifactStore,
    copies: Vec<maka_agent_state::artifacts::CopyArtifact>,
    session: String,
    turn: String,
    proactive: bool,
    message_id: String,
    fingerprint: String,
    messages: Vec<RecordedBotMessage>,
    at: i64,
    discovery: Option<DiscoveryPublication>,
    choice_guards: Vec<Arc<tokio::sync::OwnedMutexGuard<()>>>,
}

fn append_root_error(error: &maka_event_log::StoreError) -> ToolError {
    use maka_event_log::StoreError as RootError;
    match error {
        RootError::Shared(cause) => append_root_error(cause),
        RootError::StatementRejected { cause, .. } => append_root_error(cause),
        RootError::CommitUnknown(_)
        | RootError::OperationUnknown
        | RootError::RollbackFailed { .. } => ToolError::OutcomeUnknown(error.to_string()),
        _ => ToolError::Failed(error.to_string()),
    }
}

impl AppendBotOutbox {
    fn read_optional<T: serde::de::DeserializeOwned>(
        &self,
        db: &rusqlite::Connection,
        key: &str,
    ) -> Result<(Option<u64>, Option<T>), maka_event_log::StoreError> {
        let Some(entry) = self.storage.read_in_transaction(db, key, &self.writer)? else {
            return Ok((None, None));
        };
        let Some(value) = entry.data.value() else {
            return Ok((Some(entry.revision), None));
        };
        Ok((
            Some(entry.revision),
            Some(serde_json::from_value(value.clone())?),
        ))
    }
}

impl maka_event_log::writeback::Statement for AppendBotOutbox {
    type Value = (Appended, Option<tokio::sync::watch::Sender<()>>);
    type Output = Appended;

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained: Vec<Arc<dyn std::marker::Send + Sync>> = self
            .choice_guards
            .iter()
            .map(|guard| guard.clone() as Arc<dyn std::marker::Send + Sync>)
            .collect();
        for copy in &self.copies {
            retained.extend(
                self.artifacts
                    .copy_statement(copy.clone(), &self.writer)
                    .retain(),
            );
        }
        retained
    }

    fn execute(
        &self,
        db: &rusqlite::Connection,
    ) -> Result<maka_event_log::writeback::Prepared<Self::Value>, maka_event_log::StoreError> {
        use maka_event_log::{
            StoreError as RootError,
            writeback::{Notification, Prepared},
        };
        if let (_, Some(call)) =
            self.read_optional::<Call>(db, &call_key(&self.session, &self.message_id))?
        {
            if call.message_id == self.message_id && call.fingerprint == self.fingerprint {
                return Ok(Prepared {
                    value: (
                        Appended::Duplicate {
                            count: call.count,
                            updated_choices: call.updated_choices,
                        },
                        None,
                    ),
                    changed: false,
                    notification: Notification::NONE,
                });
            }
            return Err(RootError::InvalidTransition(
                "messageId was already used with different content; choose a new messageId".into(),
            ));
        }

        let (revision, head) = self.read_optional::<Head>(db, &head_key(&self.session))?;
        let mut head = head.unwrap_or_default();
        let through = head.through;
        let has_any_choices = self.messages.iter().any(|item| item.choices.is_some());
        let (open_rev, mut open_index) = if has_any_choices {
            read_open_choices_in_tx(&self.storage, db, &self.writer, &self.session, through)?
        } else {
            (None, OpenChoicesIndex::default())
        };

        let mut mutations = Vec::with_capacity(self.messages.len() + 3);
        let mut appended_count = 0u64;
        let mut updated_choices = 0u64;
        let mut open_choices_dirty = false;
        let updated_at = u64::try_from(self.at.max(0)).unwrap_or(0);

        let batch_explicit_ids: std::collections::HashSet<&str> = self
            .messages
            .iter()
            .filter_map(|item| item.choices.as_ref().and_then(|c| c.id.as_deref()))
            .collect();

        for (index, item) in self.messages.iter().enumerate() {
            let mut attached_choices = item.choices.clone();
            if let Some(choice_input) = attached_choices.as_ref()
                && let Some(explicit_id) = choice_input.id.as_deref()
            {
                let matching_positions: Vec<usize> = open_index
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(pos, entry)| {
                        (entry.choices.id == explicit_id && entry.choices.is_open()).then_some(pos)
                    })
                    .collect();
                if matching_positions.len() > 1 {
                    return Err(RootError::InvalidTransition(format!(
                        "Multiple open choice cards share id '{explicit_id}'; cannot update unambiguously."
                    )));
                }
                if let Some(&existing_pos) = matching_positions.first() {
                    let target_seq = open_index.items[existing_pos].sequence;
                    let target_key = message_key(&self.session, target_seq);
                    let (target_rev, existing_msg) =
                        self.read_optional::<BotMessage>(db, &target_key)?;
                    let Some(mut target_msg) = existing_msg else {
                        return Err(RootError::InvalidTransition("bot_choice_not_found".into()));
                    };
                    let Some(target_prompt) = target_msg.choices.as_mut() else {
                        return Err(RootError::InvalidTransition("bot_choice_not_found".into()));
                    };
                    if target_prompt.is_open() {
                        target_prompt.prompt = choice_input.prompt.clone();
                        target_prompt.mode = choice_input.mode;
                        target_prompt.options = choice_input.options.clone();
                        target_prompt.allow_other = choice_input.allow_other;
                        target_prompt.revision = target_prompt.revision.saturating_add(1);
                        target_prompt.updated_at = Some(updated_at);
                        let updated_prompt = target_prompt.clone();
                        open_index.items[existing_pos].choices = updated_prompt.clone();
                        head.push_choice_update(
                            target_seq,
                            target_msg.turn_id.clone(),
                            updated_prompt,
                        );
                        mutations.push(Mutation {
                            key: target_key,
                            expected_revision: target_rev,
                            data: Data::Present(serde_json::to_value(&target_msg)?),
                        });
                        updated_choices += 1;
                        open_choices_dirty = true;
                        attached_choices = None;
                        if item.text.trim().is_empty() && item.attachments.is_empty() {
                            continue;
                        }
                    } else {
                        open_index.items.remove(existing_pos);
                        open_choices_dirty = true;
                    }
                }
            }

            appended_count += 1;
            let sequence = through + appended_count;
            let prompt = attached_choices.map(|mut c| {
                if c.id.is_none() {
                    let id_taken = |candidate: &str| {
                        open_index
                            .items
                            .iter()
                            .any(|entry| entry.choices.id == candidate)
                            || batch_explicit_ids.contains(candidate)
                    };
                    let default_id = format!("D{sequence}");
                    if id_taken(&default_id) {
                        let mut suffix = 1u32;
                        loop {
                            let candidate = format!("D{sequence}_{suffix}");
                            if !id_taken(&candidate) {
                                c.id = Some(candidate);
                                break;
                            }
                            suffix += 1;
                        }
                    }
                }
                c.into_prompt(sequence)
            });
            if let Some(open_prompt) = prompt.as_ref() {
                open_index.items.push(BotOpenChoice {
                    sequence,
                    turn_id: Some(self.turn.clone()),
                    at: self.at,
                    choices: open_prompt.clone(),
                });
                open_choices_dirty = true;
            }
            mutations.push(Mutation {
                key: message_key(&self.session, sequence),
                expected_revision: None,
                data: Data::Present(serde_json::to_value(&BotMessage {
                    discovery: self.discovery.clone(),
                    sequence,
                    message_id: self.message_id.clone(),
                    index: index as u32,
                    text: item.text.clone(),
                    attachments: item.attachments.clone(),
                    choices: prompt,
                    at: self.at,
                    turn_id: Some(self.turn.clone()),
                })?),
            });
        }

        head.through = through + appended_count;
        mutations.push(Mutation {
            key: head_key(&self.session),
            expected_revision: revision,
            data: Data::Present(serde_json::to_value(&head)?),
        });
        mutations.push(Mutation {
            key: call_key(&self.session, &self.message_id),
            expected_revision: None,
            data: Data::Present(serde_json::to_value(&Call {
                message_id: self.message_id.clone(),
                fingerprint: self.fingerprint.clone(),
                first: if appended_count > 0 {
                    through + 1
                } else {
                    through
                },
                count: appended_count,
                proactive: self.proactive,
                updated_choices,
            })?),
        });
        if open_choices_dirty {
            open_index.items.sort_by_key(|entry| entry.sequence);
            mutations.push(Mutation {
                key: open_choices_key(&self.session),
                expected_revision: open_rev,
                data: Data::Present(serde_json::to_value(&open_index)?),
            });
        }

        let mut changed = false;
        let mut notification = Notification::NONE;
        for copy in &self.copies {
            let copied = self
                .artifacts
                .copy_statement(copy.clone(), &self.writer)
                .execute(db)?;
            changed |= copied.changed;
            notification = notification.combine(copied.notification);
        }
        let outbox = self
            .storage
            .prepare_statement(mutations, &self.writer)?
            .execute(db)?;
        changed |= outbox.changed;
        notification = notification.combine(outbox.notification);

        Ok(Prepared {
            value: (
                Appended::Recorded {
                    count: appended_count,
                    updated_choices,
                },
                Some(self.changed.clone()),
            ),
            changed,
            notification,
        })
    }

    fn committed((appended, changed): Self::Value) -> Self::Output {
        if let Some(tx) = changed {
            tx.send_replace(());
        }
        appended
    }

    fn isolated_rejection(error: &maka_event_log::StoreError) -> bool {
        use maka_event_log::StoreError as RootError;
        matches!(
            error,
            RootError::StatementRejected { .. }
                | RootError::InvalidTransition(_)
                | RootError::RevisionConflict { .. }
        ) || matches!(
            error.underlying(),
            RootError::InvalidTransition(_) | RootError::RevisionConflict { .. }
        )
    }
}

/// Written with the claim of every Bot Session, so a replaced Bot is still known as
/// one. It confers no authority; only the current registration does.
fn former_key(session: &str) -> String {
    format!("former/{session}")
}
fn read_key(session: &str) -> String {
    format!("outbox/{session}/read")
}
fn head_key(session: &str) -> String {
    format!("outbox/{session}/head")
}
pub(super) fn open_choices_key(session: &str) -> String {
    format!("outbox/{session}/open_choices")
}

pub(super) fn read_open_choices_in_tx(
    storage: &maka_host_runtime::storage::Storage,
    db: &rusqlite::Connection,
    writer: &maka_event_log::root_store::DataWriter,
    session: &str,
    through: u64,
) -> Result<(Option<u64>, OpenChoicesIndex), maka_event_log::StoreError> {
    let key = open_choices_key(session);
    if let Some(entry) = storage.read_in_transaction(db, &key, writer)? {
        let index = match entry.data.value() {
            Some(value) => serde_json::from_value::<OpenChoicesIndex>(value.clone())?,
            None => OpenChoicesIndex::default(),
        };
        return Ok((Some(entry.revision), index));
    }
    if through == 0 {
        return Ok((None, OpenChoicesIndex::default()));
    }
    // Cold backfill runs asynchronously via `Bot::ensure_open_choices_index` outside SQLite
    // write locks; never synchronously scan `1..=through` inside a write transaction.
    Err(maka_event_log::StoreError::InvalidTransition(
        "bot_open_choices_index_uninitialized".into(),
    ))
}

fn call_key(session: &str, message_id: &str) -> String {
    format!(
        "outbox/{session}/call/{}",
        hex::encode(Sha256::digest(message_id.as_bytes()))
    )
}
fn messages_prefix(session: &str) -> String {
    format!("outbox/{session}/message/")
}
fn message_key(session: &str, sequence: u64) -> String {
    format!("{}{sequence:020}", messages_prefix(session))
}

mod choices;
mod publication;
mod wake;

#[cfg(test)]
pub(in crate::owner) use choices::OPEN_CHOICES_TRANSIENT_PREFIX;
pub(in crate::owner) use choices::{
    BotChoiceImSelection, combine_bot_message_text_and_choices,
    format_bot_choice_im_already_resolved, format_bot_choice_im_dismissed,
    format_bot_choice_im_invalid, format_bot_choice_im_updated, format_open_choices_transient_note,
    parse_bot_choice_im_command, parse_bot_choice_im_selection,
};

#[derive(Clone)]
struct LandmarkLabelCache {
    session_id: String,
    through: u64,
    choice_update_revision: u64,
    labels: HashMap<String, String>,
}

pub(super) struct Bot {
    pub(super) storage: Arc<maka_host_runtime::storage::Storage>,
    owner: OnceLock<Weak<Owner>>,
    current: RwLock<Registration>,
    /// Disposable in-memory derived `turn_id -> <=96B label` cache for the active Bot.
    /// Never held across storage I/O; cleared when Bot identity changes.
    landmark_cache: RwLock<Option<LandmarkLabelCache>>,
    #[cfg(test)]
    landmark_scan_count: std::sync::atomic::AtomicU64,
    creation: Arc<Mutex<()>>,
    changed: tokio::sync::watch::Sender<()>,
    choice_locks: choices::BotChoiceLocks,
}
impl Bot {
    pub fn new(store: Arc<RootStore>, prefix: String) -> Self {
        Self {
            storage: Arc::new(maka_host_runtime::storage::Storage::new(
                store,
                prefix,
                Namespace::new("maka.bot", maka_plugin_core::scope::Scope::Profile)
                    .expect("bot namespace"),
            )),
            owner: OnceLock::new(),
            current: RwLock::new(Registration::default()),
            landmark_cache: RwLock::new(None),
            #[cfg(test)]
            landmark_scan_count: std::sync::atomic::AtomicU64::new(0),
            creation: Arc::new(Mutex::new(())),
            changed: tokio::sync::watch::channel(()).0,
            choice_locks: choices::BotChoiceLocks::default(),
        }
    }
    /// Read the registered Bot before any queued work is scheduled.
    pub async fn load(&self) -> Result<(), StoreError> {
        let (revision, record) = self.read::<Record>(RECORD_KEY).await?;
        self.observe(Registration {
            revision,
            session: record.map(|record| record.session_id),
        });
        Ok(())
    }
    pub fn bind(&self, owner: &Arc<Owner>) {
        self.owner
            .set(Arc::downgrade(owner))
            .expect("bot bound once");
    }
    pub async fn finish(&self) -> Result<(), String> {
        self.storage.finish().await
    }
    /// The single decision of whether a Session is the Bot.
    pub(super) fn is(&self, session: &str) -> bool {
        self.current
            .read()
            .expect("bot identity")
            .session
            .as_deref()
            == Some(session)
    }
    pub(super) async fn is_or_was(&self, session: &str) -> Result<bool, String> {
        Ok(self.is(session)
            || self
                .storage
                .read(former_key(session))
                .await
                .map_err(|error| error.to_string())?
                .is_some())
    }

    pub(super) fn prepare_creation_storage(
        &self,
        mutations: Vec<Mutation>,
        writer: &maka_event_log::root_store::DataWriter,
    ) -> Result<
        (
            Option<usize>,
            impl maka_event_log::writeback::Statement<Value = StorageRecords, Output = StorageRecords>
            + Clone
            + use<>,
        ),
        maka_event_log::StoreError,
    > {
        // Storage prefixes keys; DataBatch preserves input order through execute.
        let registration = mutations
            .iter()
            .position(|mutation| mutation.key == RECORD_KEY);
        self.storage
            .prepare_statement(mutations, writer)
            .map(|statement| (registration, statement))
    }

    pub(super) fn observe(&self, registration: Registration) {
        let mut current = self.current.write().expect("bot identity");
        if registration.revision <= current.revision {
            return;
        }
        let changed = current.session != registration.session;
        *current = registration;
        drop(current);
        if changed {
            *self.landmark_cache.write().expect("bot landmark cache") = None;
            self.changed.send_replace(());
        }
    }
    pub(super) fn session(&self) -> Option<String> {
        self.current.read().expect("bot identity").session.clone()
    }
    pub(super) async fn has_message(&self, session: &str, message: &str) -> Result<bool, String> {
        Ok(self
            .read::<Call>(&call_key(session, message))
            .await
            .map_err(|e| e.to_string())?
            .1
            .is_some_and(|call| call.message_id == message))
    }
    pub(super) async fn is_proactive_call(
        &self,
        session: &str,
        message: &str,
    ) -> Result<bool, String> {
        Ok(self
            .read::<Call>(&call_key(session, message))
            .await
            .map_err(|e| e.to_string())?
            .1
            .is_some_and(|call| call.message_id == message && call.proactive))
    }
    pub(super) async fn outbox_message(
        &self,
        session: &str,
        sequence: u64,
    ) -> Result<Option<BotMessage>, String> {
        self.read::<BotMessage>(&message_key(session, sequence))
            .await
            .map(|(_, message)| message)
            .map_err(|e| e.to_string())
    }
    async fn published_discovery(
        &self,
        session: &str,
        message: &str,
    ) -> Result<Option<DiscoveryPublication>, String> {
        let Some(call) = self
            .read::<Call>(&call_key(session, message))
            .await
            .map_err(|e| e.to_string())?
            .1
        else {
            return Ok(None);
        };
        Ok(self
            .outbox_message(session, call.first)
            .await?
            .and_then(|message| message.discovery))
    }
    pub fn tools(self: &Arc<Self>) -> Vec<ToolRegistration> {
        vec![
            ToolRegistration {
                definition: ToolDefinition {
                    provider: None,
                    name: SEND_USER.into(),
                    description: "Send messages to your user. This is the only way the user sees anything from you; ordinary replies stay internal. Each message may include markdown text, optional attachments (attachment:<id> or maka://session/<worker>/attachments/<id> for images, audio, video, or files), an optional non-blocking inline choice card (choices: 1..8 single/multi options; reusing an open choice's id updates that card in place instead of creating a duplicate), or any combination. Send only when something is worth the user's attention, and send nothing otherwise. Reuse the same messageId when retrying the same content.".into(),
                    input_schema: serde_json::to_value(schemars::schema_for!(SendUserInput))
                        .expect("SendUser schema"),
                    output_schema: None,
                    freeform: None,
                },
                nesting: ToolNesting::Nestable,
                semantics: ToolSemantics::ExclusiveStep,
                handler: ToolHandler::Prepared(self.clone()),
            },
            ToolRegistration {
                definition: ToolDefinition {
                    provider: None,
                    name: CHOICE_STATUS.into(),
                    description: "Update or silently dismiss an open Bot choice card in place without sending a new chat message. Use action='update' when facts or options change, and action='dismiss' as soon as an open card is no longer needed.".into(),
                    input_schema: serde_json::to_value(schemars::schema_for!(ChoiceStatusInput))
                        .expect("ChoiceStatus schema"),
                    output_schema: None,
                    freeform: None,
                },
                nesting: ToolNesting::Nestable,
                semantics: ToolSemantics::ExclusiveStep,
                handler: ToolHandler::Prepared(self.clone()),
            },
            ToolRegistration {
                definition: ToolDefinition {
                    provider: None,
                    name: SLEEP.into(),
                    description: "End this Turn and wait. You are woken by a user message, a finished background task or a scheduled event; there is no duration to choose, and nothing runs until one of them arrives. Call it on its own as your last action, after any SendUser, once nothing is left to do now. It is refused while a message is about to reach you in this Turn; handle that message first.".into(),
                    input_schema: serde_json::to_value(schemars::schema_for!(SleepInput))
                        .expect("sleep schema"),
                    output_schema: None,
                    freeform: None,
                },
                nesting: ToolNesting::DirectOnly,
                semantics: ToolSemantics::FinishTurn,
                handler: ToolHandler::Prepared(self.clone()),
            },
        ]
    }
    async fn read<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<(Option<u64>, Option<T>), StoreError> {
        let record = self.storage.read(key.into()).await?;
        let revision = record.as_ref().map(|record| record.revision);
        let value = match record.and_then(|record| record.data.value().cloned()) {
            Some(value) => Some(
                serde_json::from_value(value)
                    .map_err(|error| StoreError::Unavailable(error.to_string()))?,
            ),
            None => None,
        };
        Ok((revision, value))
    }
    fn mutation<T: Serialize>(
        key: String,
        expected: Option<u64>,
        value: &T,
    ) -> Result<Mutation, StoreError> {
        Ok(Mutation {
            key,
            expected_revision: expected,
            data: Data::Present(
                serde_json::to_value(value)
                    .map_err(|error| StoreError::Unavailable(error.to_string()))?,
            ),
        })
    }
    pub(super) async fn open_choices(
        &self,
        session: &str,
    ) -> Result<Vec<BotOpenChoice>, StoreError> {
        self.ensure_open_choices_index(session).await
    }

    pub(super) async fn ensure_open_choices_index(
        &self,
        session: &str,
    ) -> Result<Vec<BotOpenChoice>, StoreError> {
        let key = open_choices_key(session);
        if let (_, Some(index)) = self.read::<OpenChoicesIndex>(&key).await? {
            return Ok(index.items);
        }
        let head = self
            .read::<Head>(&head_key(session))
            .await?
            .1
            .unwrap_or_default();
        if head.through == 0 {
            return Ok(Vec::new());
        }
        let prefix = messages_prefix(session);
        let mut cursor = None;
        let mut items = Vec::new();
        loop {
            let page = self
                .storage
                .scan(Scan {
                    prefix: prefix.clone(),
                    after: cursor.clone(),
                })
                .await?;
            for entry in page.entries {
                let Some(value) = entry.record.data.value() else {
                    continue;
                };
                let message: BotMessage = serde_json::from_value(value.clone())
                    .map_err(|error| StoreError::Unavailable(error.to_string()))?;
                if let Some(choices) = message.choices
                    && choices.is_open()
                {
                    items.push(BotOpenChoice {
                        sequence: message.sequence,
                        turn_id: message.turn_id,
                        at: message.at,
                        choices,
                    });
                }
            }
            if page.next_after.is_none() {
                break;
            }
            cursor = page.next_after;
        }
        items.sort_by_key(|entry| entry.sequence);
        let index = OpenChoicesIndex { items };
        match self
            .storage
            .batch(vec![Self::mutation(key.clone(), None, &index)?])
            .await
        {
            Ok(_) => Ok(index.items),
            Err(StoreError::Conflict { .. }) => Ok(self
                .read::<OpenChoicesIndex>(&key)
                .await?
                .1
                .map_or_else(Vec::new, |latest| latest.items)),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn existing_call(
        &self,
        session: &str,
        message_id: &str,
        fingerprint: &str,
    ) -> Result<Option<(u64, u64)>, ToolError> {
        let Some(call) = self
            .read::<Call>(&call_key(session, message_id))
            .await
            .map_err(storage)?
            .1
        else {
            return Ok(None);
        };
        if call.message_id == message_id && call.fingerprint == fingerprint {
            Ok(Some((call.count, call.updated_choices)))
        } else {
            Err(ToolError::Failed(
                "messageId was already used with different content; choose a new messageId".into(),
            ))
        }
    }
    /// Append one `SendUser` call atomically: its call record, its messages and the
    /// advanced head commit together. A retried call with the same id and content is
    /// a duplicate; the same id with different content is refused.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn append(
        &self,
        writer: maka_event_log::root_store::DataWriter,
        artifacts: maka_agent_state::artifacts::ArtifactStore,
        copies: Vec<maka_agent_state::artifacts::CopyArtifact>,
        session: &str,
        turn: &str,
        proactive: bool,
        message_id: &str,
        fingerprint: &str,
        messages: Vec<RecordedBotMessage>,
        at: i64,
        discovery: Option<DiscoveryPublication>,
    ) -> Result<Appended, ToolError> {
        let mut choice_guards = Vec::new();
        if messages.iter().any(|item| item.choices.is_some()) {
            let open = self
                .ensure_open_choices_index(session)
                .await
                .map_err(storage)?;
            let mut target_seqs: Vec<u64> = messages
                .iter()
                .filter_map(|item| item.choices.as_ref()?.id.as_deref())
                .filter_map(|explicit_id| {
                    open.iter()
                        .rev()
                        .find(|entry| entry.choices.id == explicit_id)
                        .map(|entry| entry.sequence)
                })
                .collect();
            target_seqs.sort_unstable();
            target_seqs.dedup();
            for seq in target_seqs {
                choice_guards.push(Arc::new(self.choice_locks.lock(session, seq).await));
            }
        }
        writer
            .write(AppendBotOutbox {
                storage: self.storage.clone(),
                changed: self.changed.clone(),
                writer: writer.clone(),
                artifacts,
                copies,
                session: session.to_owned(),
                turn: turn.to_owned(),
                proactive,
                message_id: message_id.to_owned(),
                fingerprint: fingerprint.to_owned(),
                messages,
                at,
                discovery,
                choice_guards,
            })
            .await
            .map_err(|error| append_root_error(&error))
    }
    /// Advance the read cursor; a stale acknowledgement leaves it where it is.
    async fn mark_read(&self, session: &str, through: u64) -> Result<(), StoreError> {
        let key = read_key(session);
        loop {
            let (revision, previous) = self.read::<Head>(&key).await?;
            if previous.unwrap_or_default().through >= through {
                return Ok(());
            }
            match self
                .storage
                .batch(vec![Self::mutation(
                    key.clone(),
                    revision,
                    &Head {
                        through,
                        ..Head::default()
                    },
                )?])
                .await
            {
                Ok(_) => {
                    self.changed.send_replace(());
                    return Ok(());
                }
                Err(StoreError::Conflict { .. }) => continue,
                Err(error) => return Err(error),
            }
        }
    }
    async fn page(
        &self,
        session: &str,
        after: u64,
        limit: usize,
    ) -> Result<(Head, Vec<BotMessage>, bool), StoreError> {
        let head = self
            .read::<Head>(&head_key(session))
            .await?
            .1
            .unwrap_or_default();
        if limit == 0 {
            return Ok((head, vec![], false));
        }
        let prefix = messages_prefix(session);
        let mut cursor = (after > 0).then(|| message_key(session, after));
        let mut messages = Vec::new();
        loop {
            let page = self
                .storage
                .scan(Scan {
                    prefix: prefix.clone(),
                    after: cursor.clone(),
                })
                .await?;
            for entry in page.entries {
                if let Some(value) = entry.record.data.value() {
                    messages.push(
                        serde_json::from_value::<BotMessage>(value.clone())
                            .map_err(|error| StoreError::Unavailable(error.to_string()))?,
                    );
                }
                if messages.len() > limit {
                    break;
                }
            }
            if messages.len() > limit || page.next_after.is_none() {
                break;
            }
            cursor = page.next_after;
        }
        let more = messages.len() > limit;
        messages.truncate(limit);
        Ok((head, messages, more))
    }

    /// Fold outbox pages directly into `turn_id -> <=96B preview` without buffering
    /// full `BotMessage` payloads across pages, honoring request cancellation.
    /// For the active Bot, reuses an in-memory incremental cache keyed by `Head.through`
    /// so unchanged reads are O(1) (zero outbox scans) and new messages fold only the delta.
    async fn landmark_labels(
        &self,
        session: &str,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<HashMap<String, String>, String> {
        if stop.is_cancelled() {
            return Err("bot landmark scan cancelled".into());
        }
        let head_storage_key = head_key(session);
        let head = tokio::select! {
            biased;
            _ = stop.cancelled() => {
                return Err("bot landmark scan cancelled".into());
            }
            head = self.read::<Head>(&head_storage_key) => {
                head.map_err(|error| error.to_string())?.1.unwrap_or_default()
            }
        };
        let is_active = self.is(session);
        if head.through == 0 {
            if is_active {
                let mut guard = self.landmark_cache.write().expect("bot landmark cache");
                if self.is(session) {
                    *guard = Some(LandmarkLabelCache {
                        session_id: session.to_owned(),
                        through: 0,
                        choice_update_revision: head.choice_update_revision,
                        labels: HashMap::new(),
                    });
                }
            }
            return Ok(HashMap::new());
        }
        enum CacheSeed {
            Exact(HashMap<String, String>),
            Incremental {
                base_through: u64,
                labels: HashMap<String, String>,
                prompt_edit_sequences: Vec<u64>,
            },
            FullRescan,
        }

        let seed = if is_active {
            let guard = self.landmark_cache.read().expect("bot landmark cache");
            match guard.as_ref() {
                Some(cached)
                    if cached.session_id == session
                        && cached.through == head.through
                        && cached.choice_update_revision == head.choice_update_revision =>
                {
                    CacheSeed::Exact(cached.labels.clone())
                }
                Some(cached)
                    if cached.session_id == session
                        && cached.through <= head.through
                        && cached.choice_update_revision <= head.choice_update_revision =>
                {
                    let updates_contiguous = cached.choice_update_revision
                        == head.choice_update_revision
                        || (head.choice_updates.first().is_some_and(|first| {
                            first.revision <= cached.choice_update_revision + 1
                        }) && head
                            .choice_updates
                            .last()
                            .is_some_and(|last| last.revision >= head.choice_update_revision));
                    if updates_contiguous {
                        // Only in-place prompt edits on open cards can change a turn's landmark
                        // preview; terminal resolve/dismiss updates keep the prompt untouched.
                        let mut prompt_edit_sequences = Vec::new();
                        for update in &head.choice_updates {
                            if update.revision > cached.choice_update_revision
                                && update.choices.is_open()
                                && update.sequence <= cached.through
                                && !prompt_edit_sequences.contains(&update.sequence)
                            {
                                prompt_edit_sequences.push(update.sequence);
                            }
                        }
                        CacheSeed::Incremental {
                            base_through: cached.through,
                            labels: cached.labels.clone(),
                            prompt_edit_sequences,
                        }
                    } else {
                        CacheSeed::FullRescan
                    }
                }
                _ => CacheSeed::FullRescan,
            }
        } else {
            CacheSeed::FullRescan
        };

        let (base_through, mut labels, prompt_edit_sequences) = match seed {
            CacheSeed::Exact(labels) => return Ok(labels),
            CacheSeed::Incremental {
                base_through,
                labels,
                prompt_edit_sequences,
            } => (base_through, labels, prompt_edit_sequences),
            CacheSeed::FullRescan => (0, HashMap::new(), Vec::new()),
        };

        for edited_seq in prompt_edit_sequences {
            if stop.is_cancelled() {
                return Err("bot landmark scan cancelled".into());
            }
            let (_, Some(message)) = self
                .read::<BotLandmarkEntry>(&message_key(session, edited_seq))
                .await
                .map_err(|error| error.to_string())?
            else {
                continue;
            };
            let Some(turn_id) = message.turn_id.filter(|id| !id.is_empty()) else {
                continue;
            };
            if !message.text.trim().is_empty() {
                continue;
            }
            // If a later message in the same turn (within cached.through) produced a non-empty
            // label, that later message still owns the turn preview.
            let mut overridden_by_later_in_turn = false;
            let mut probe_seq = edited_seq + 1;
            while probe_seq <= base_through {
                let (_, Some(next_msg)) = self
                    .read::<BotLandmarkEntry>(&message_key(session, probe_seq))
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    break;
                };
                if next_msg.turn_id.as_deref() != Some(turn_id.as_str()) {
                    break;
                }
                let next_label = landmark_preview_fields(
                    &next_msg.text,
                    next_msg.choices.as_ref().map(|c| c.prompt.as_str()),
                    &next_msg.attachments,
                );
                if !next_label.is_empty() {
                    overridden_by_later_in_turn = true;
                    break;
                }
                probe_seq += 1;
            }
            if !overridden_by_later_in_turn {
                let label = landmark_preview_fields(
                    &message.text,
                    message.choices.as_ref().map(|c| c.prompt.as_str()),
                    &message.attachments,
                );
                if !label.is_empty() {
                    labels.insert(turn_id, label);
                } else {
                    labels.entry(turn_id).or_default();
                }
            }
        }

        let prefix = messages_prefix(session);
        let mut cursor = (base_through > 0).then(|| message_key(session, base_through));
        let mut reached_head = false;
        while base_through < head.through {
            if stop.is_cancelled() {
                return Err("bot landmark scan cancelled".into());
            }
            #[cfg(test)]
            self.landmark_scan_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let page = tokio::select! {
                biased;
                _ = stop.cancelled() => {
                    return Err("bot landmark scan cancelled".into());
                }
                page = self.storage.scan(Scan {
                    prefix: prefix.clone(),
                    after: cursor.clone(),
                }) => page.map_err(|error| error.to_string())?,
            };
            for entry in page.entries {
                if stop.is_cancelled() {
                    return Err("bot landmark scan cancelled".into());
                }
                let Data::Present(value) = entry.record.data else {
                    continue;
                };
                let message: BotLandmarkEntry =
                    serde_json::from_value(value).map_err(|error| error.to_string())?;
                if message.sequence > head.through {
                    reached_head = true;
                    break;
                }
                let Some(turn_id) = message.turn_id.filter(|id| !id.is_empty()) else {
                    continue;
                };
                let label = landmark_preview_fields(
                    &message.text,
                    message.choices.as_ref().map(|c| c.prompt.as_str()),
                    &message.attachments,
                );
                if !label.is_empty() {
                    labels.insert(turn_id, label);
                } else {
                    labels.entry(turn_id).or_default();
                }
            }
            if reached_head || page.next_after.is_none() {
                break;
            }
            cursor = page.next_after;
        }

        if is_active && self.is(session) {
            let mut guard = self.landmark_cache.write().expect("bot landmark cache");
            if self.is(session) {
                let should_update = match guard.as_ref() {
                    Some(existing) if existing.session_id == session => {
                        head.through > existing.through
                            || head.choice_update_revision > existing.choice_update_revision
                    }
                    _ => true,
                };
                if should_update {
                    *guard = Some(LandmarkLabelCache {
                        session_id: session.to_owned(),
                        through: head.through,
                        choice_update_revision: head.choice_update_revision,
                        labels: labels.clone(),
                    });
                }
            }
        }
        Ok(labels)
    }

    pub(super) async fn recent_messages(
        &self,
        session: &str,
        limit: usize,
    ) -> Result<Vec<BotMessage>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let (head, _, _) = self.page(session, 0, 0).await?;
        if head.through == 0 {
            return Ok(Vec::new());
        }
        let after = head.through.saturating_sub(limit as u64);
        let (_, messages, _) = self.page(session, after, limit).await?;
        Ok(messages)
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendUserInput {
    /// When notifying about a discovery, retain the original record and decision
    /// in this call instead of spending another model step on bookkeeping.
    discovery: Option<DiscoveryDecision>,
    /// Idempotency key you choose for this call; reuse it only to retry the same content.
    #[schemars(length(min = 1))]
    message_id: String,
    /// One or more messages, shown to the user in order.
    #[schemars(length(min = 1))]
    messages: Vec<SendUserMessage>,
}
pub(super) struct RecordedBotMessage {
    pub text: String,
    pub attachments: Vec<crate::contract::BotAttachment>,
    pub choices: Option<choices::NormalizedChoiceInput>,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendUserMessage {
    /// Markdown text shown to the user. May be omitted when `attachments` or `choices` is set.
    #[serde(default)]
    text: String,
    /// Optional attachments delivered directly to the user: `attachment:<id>` or
    /// `maka://session/<id>/attachments/<id>`.
    #[serde(default)]
    attachments: Vec<String>,
    /// Optional non-blocking inline choice card for structured user decisions (multiple cards
    /// may coexist across messages; user replies arrive asynchronously as ordinary messages).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choices: Option<choices::SendUserChoiceInput>,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscoveryDecision {
    record: String,
    reason: String,
}

/// Action to apply to an open Bot inline choice card.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ChoiceStatusAction {
    Update,
    Dismiss,
}

/// Update or silently dismiss an open inline choice card without sending a chat message.
#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChoiceStatusInput {
    /// `"update"` refreshes an open card in place; `"dismiss"` closes it silently.
    action: ChoiceStatusAction,
    /// Choice card id to update or dismiss.
    #[schemars(length(min = 1, max = 24))]
    id: String,
    /// Replacement prompt text (only for `action: "update"`).
    #[serde(default)]
    #[schemars(length(min = 1, max = 400))]
    prompt: Option<String>,
    /// Replacement selection mode (only for `action: "update"`).
    #[serde(default)]
    mode: Option<BotChoiceMode>,
    /// Replacement option list, 1..=8 items (only for `action: "update"`).
    #[serde(default)]
    #[schemars(length(min = 1, max = 8))]
    options: Option<Vec<choices::SendUserChoiceOptionInput>>,
    /// Replacement `allowOther` flag (only for `action: "update"`).
    #[serde(default)]
    allow_other: Option<bool>,
    /// Optional short reason recorded on dismissal (only for `action: "dismiss"`).
    #[serde(default)]
    #[schemars(length(max = 240))]
    reason: Option<String>,
}

/// `sleep` has no duration; an optional discovery decision settles with the Turn.
#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SleepInput {
    /// Optionally record why a discovery was withheld while ending this Turn.
    discovery: Option<DiscoveryDecision>,
}

impl ToolPreparer for Bot {
    fn names(&self) -> Vec<String> {
        vec![SEND_USER.into(), CHOICE_STATUS.into(), SLEEP.into()]
    }
    fn prepare(
        &self,
        name: String,
        input: Value,
        context: ToolCallContext,
        cancellation: CancellationToken,
    ) -> PreparationFuture {
        let owner = self.owner.get().and_then(Weak::upgrade);
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(ToolRejection::Cancelled);
            }
            if name != SEND_USER && name != CHOICE_STATUS && name != SLEEP {
                return Err(ToolRejection::Unavailable);
            }
            let owner = owner.ok_or(ToolRejection::Unavailable)?;
            if name == CHOICE_STATUS {
                let parsed: ChoiceStatusInput = serde_json::from_value(input).map_err(invalid)?;
                owner
                    .check_bot_invocation(&context)
                    .await
                    .map_err(|message| ToolRejection::PreparationFailed { message })?;
                let choice_id = choices::validate_choice_id(&parsed.id).map_err(invalid)?;
                match parsed.action {
                    ChoiceStatusAction::Update => {
                        if parsed.reason.is_some() {
                            return Err(invalid("ChoiceStatus update does not accept reason"));
                        }
                        let ChoiceStatusInput {
                            prompt,
                            mode,
                            options,
                            allow_other,
                            ..
                        } = parsed;
                        let prompt = prompt
                            .as_deref()
                            .map(choices::validate_choice_prompt_text)
                            .transpose()
                            .map_err(invalid)?;
                        let options = options
                            .as_deref()
                            .map(choices::validate_choice_options)
                            .transpose()
                            .map_err(invalid)?;
                        if prompt.is_none()
                            && mode.is_none()
                            && options.is_none()
                            && allow_other.is_none()
                        {
                            return Err(invalid(
                                "ChoiceStatus update requires at least one of prompt, mode, options, or allowOther",
                            ));
                        }
                        return Ok(PreparedEffect::new(move |cancellation| {
                            Box::pin(async move {
                                if cancellation.is_cancelled() {
                                    return Err(ToolError::Failed(
                                        "ChoiceStatus call cancelled".into(),
                                    ));
                                }
                                owner
                                    .check_bot_invocation(&context)
                                    .await
                                    .map_err(ToolError::Failed)?;
                                let writer = owner
                                    .store
                                    .data_writer()
                                    .map_err(|error| ToolError::Failed(error.to_string()))?;
                                let updated = owner
                                    .bot
                                    .update_open_choice_by_id(
                                        writer,
                                        &context.execution.session_id,
                                        &choice_id,
                                        choices::ChoicePatch {
                                            prompt,
                                            mode,
                                            options,
                                            allow_other,
                                        },
                                        now(),
                                    )
                                    .await?;
                                Ok(ToolSuccess::projected(
                                    ToolOutput::Json(serde_json::json!({
                                        "action": "update",
                                        "id": updated.choice_id,
                                        "sequence": updated.sequence,
                                        "revision": updated.revision,
                                        "updatedAt": updated.updated_at,
                                    })),
                                    DurableToolProjection::Text {
                                        text: format!(
                                            "Updated choice '{}' (seq {}, rev {}) in place.",
                                            updated.choice_id, updated.sequence, updated.revision
                                        ),
                                    },
                                ))
                            })
                        })
                        .presented("maka.agent.Builtin@1/ChoiceStatus".into()));
                    }
                    ChoiceStatusAction::Dismiss => {
                        if parsed.prompt.is_some()
                            || parsed.mode.is_some()
                            || parsed.options.is_some()
                            || parsed.allow_other.is_some()
                        {
                            return Err(invalid(
                                "ChoiceStatus dismiss only accepts id and optional reason",
                            ));
                        }
                        let reason = choices::normalize_dismiss_reason(parsed.reason.as_deref())
                            .map_err(invalid)?;
                        return Ok(PreparedEffect::new(move |cancellation| {
                            Box::pin(async move {
                                if cancellation.is_cancelled() {
                                    return Err(ToolError::Failed(
                                        "ChoiceStatus call cancelled".into(),
                                    ));
                                }
                                owner
                                    .check_bot_invocation(&context)
                                    .await
                                    .map_err(ToolError::Failed)?;
                                let writer = owner
                                    .store
                                    .data_writer()
                                    .map_err(|error| ToolError::Failed(error.to_string()))?;
                                let outcome = owner
                                    .bot
                                    .dismiss_open_choice_by_id(
                                        writer,
                                        &context.execution.session_id,
                                        &choice_id,
                                        reason,
                                        now(),
                                    )
                                    .await?;
                                match outcome {
                                    Some(BotChoiceDismissResult::Dismissed {
                                        sequence,
                                        choice_id,
                                        dismissed,
                                        choice_update_revision,
                                    }) => Ok(ToolSuccess::projected(
                                        ToolOutput::Json(serde_json::json!({
                                            "action": "dismiss",
                                            "id": choice_id,
                                            "sequence": sequence,
                                            "dismissed": true,
                                            "at": dismissed.at,
                                            "reason": dismissed.reason,
                                            "choiceUpdateRevision": choice_update_revision,
                                        })),
                                        DurableToolProjection::Text {
                                            text: format!(
                                                "Dismissed open choice '{choice_id}' (seq {sequence})."
                                            ),
                                        },
                                    )),
                                    Some(BotChoiceDismissResult::AlreadyResolved {
                                        sequence,
                                        choice_id,
                                        ..
                                    }) => Ok(ToolSuccess::projected(
                                        ToolOutput::Json(serde_json::json!({
                                            "action": "dismiss",
                                            "id": choice_id,
                                            "sequence": sequence,
                                            "dismissed": false,
                                            "status": "already_closed",
                                        })),
                                        DurableToolProjection::Text {
                                            text: format!(
                                                "Choice '{choice_id}' (seq {sequence}) was already closed."
                                            ),
                                        },
                                    )),
                                    Some(BotChoiceDismissResult::StaleRevision {
                                        sequence,
                                        choice_id,
                                        ..
                                    }) => Ok(ToolSuccess::projected(
                                        ToolOutput::Json(serde_json::json!({
                                            "action": "dismiss",
                                            "id": choice_id,
                                            "sequence": sequence,
                                            "dismissed": false,
                                            "status": "stale_revision",
                                        })),
                                        DurableToolProjection::Text {
                                            text: format!(
                                                "Choice '{choice_id}' (seq {sequence}) changed concurrently; retry."
                                            ),
                                        },
                                    )),
                                    None => Ok(ToolSuccess::projected(
                                        ToolOutput::Json(serde_json::json!({
                                            "action": "dismiss",
                                            "id": choice_id,
                                            "dismissed": false,
                                            "status": "not_open",
                                        })),
                                        DurableToolProjection::Text {
                                            text: format!(
                                                "No open choice card with id '{choice_id}'."
                                            ),
                                        },
                                    )),
                                }
                            })
                        })
                        .presented("maka.agent.Builtin@1/ChoiceStatus".into()));
                    }
                }
            }
            if name == SLEEP {
                let input: SleepInput = serde_json::from_value(input).map_err(invalid)?;
                owner
                    .check_bot_invocation(&context)
                    .await
                    .map_err(|message| ToolRejection::PreparationFailed { message })?;
                return Ok(PreparedEffect::new(move |cancellation| {
                    Box::pin(async move {
                        if cancellation.is_cancelled() {
                            return Err(ToolError::Failed("sleep call cancelled".into()));
                        }
                        owner
                            .check_bot_invocation(&context)
                            .await
                            .map_err(ToolError::Failed)?;
                        if owner
                            .has_steering_for(&context)
                            .await
                            .map_err(ToolError::Failed)?
                        {
                            return Err(ToolError::Failed(
                                "A message is about to reach you in this Turn. Read it and handle it before you sleep.".into(),
                            ));
                        }
                        if let Some(decision) = input.discovery {
                            owner
                                .record_discovery_decision(
                                    &context,
                                    &decision.record,
                                    &decision.reason,
                                    None,
                                )
                                .await?;
                        }
                        Ok(ToolSuccess::projected(
                            ToolOutput::Json(serde_json::json!({ "sleeping": true })),
                            DurableToolProjection::Text {
                                text: "Turn ended. You will be woken by a user message, a background task result or a scheduled event.".into(),
                            },
                        ))
                    })
                })
                .presented("maka.agent.Builtin@1/sleep".into()));
            }
            let input: SendUserInput = serde_json::from_value(input).map_err(invalid)?;
            let message_id = input.message_id.trim().to_owned();
            if message_id.is_empty() {
                return Err(invalid("messageId must not be empty"));
            }
            if input.messages.is_empty() {
                return Err(invalid("messages must not be empty"));
            }
            if input.messages.iter().any(|message| {
                message.text.trim().is_empty()
                    && message.attachments.is_empty()
                    && message.choices.is_none()
            }) {
                return Err(invalid(
                    "every message needs non-empty text, at least one attachment, or choices",
                ));
            }
            let normalized_choices: Vec<Option<choices::NormalizedChoiceInput>> = input
                .messages
                .iter()
                .map(|message| {
                    message
                        .choices
                        .as_ref()
                        .map(choices::validate_and_normalize_choice)
                        .transpose()
                })
                .collect::<Result<_, _>>()
                .map_err(invalid)?;
            {
                let mut seen_choice_ids = std::collections::HashSet::new();
                for choice in normalized_choices.iter().flatten() {
                    if let Some(id) = choice.id.as_deref()
                        && !seen_choice_ids.insert(id)
                    {
                        return Err(invalid(format!(
                            "duplicate choices.id '{id}' within the same SendUser call"
                        )));
                    }
                }
            }
            let discovery = input.discovery;
            let fingerprint =
                send_user_fingerprint(&input.messages, &normalized_choices, &discovery)
                    .map_err(invalid)?;
            let raw_messages = input.messages;
            // Checked here and again at execution: state can change in between.
            owner
                .check_bot_invocation(&context)
                .await
                .map_err(|message| ToolRejection::PreparationFailed { message })?;
            Ok(PreparedEffect::new(move |cancellation| {
                Box::pin(async move {
                    if cancellation.is_cancelled() {
                        return Err(ToolError::Failed("SendUser call cancelled".into()));
                    }
                    let runs = owner.runs.lock().await;
                    if runs.closing {
                        return Err(ToolError::Failed("SendUser unavailable".into()));
                    }
                    let captured = owner.clone();
                    let job = owner.workers.spawn(async move {
                        captured
                            .check_bot_invocation(&context)
                            .await
                            .map_err(ToolError::Failed)?;
                        let publication = if let Some(decision) = &discovery {
                            if captured.bot.has_message(&context.execution.session_id, &message_id).await.map_err(ToolError::Failed)? {
                                captured.bot.published_discovery(&context.execution.session_id, &message_id).await.map_err(ToolError::Failed)?
                            } else {
                                Some(captured.validate_discovery_decision(&context, &decision.record, &decision.reason).await?)
                            }
                        } else { None };
                        let proactive = captured
                            .is_proactive_bot_run(context.execution.run_id)
                            .await
                            .map_err(ToolError::Failed)?;
                        let appended = if let Some((count, updated_choices)) = captured
                            .bot
                            .existing_call(&context.execution.session_id, &message_id, &fingerprint)
                            .await?
                        {
                            Appended::Duplicate {
                                count,
                                updated_choices,
                            }
                        } else {
                            let at = now();
                            let call_digest =
                                call_key(&context.execution.session_id, &message_id);
                            let mut recorded = Vec::with_capacity(raw_messages.len());
                            let mut pending_copies = Vec::new();
                            for (msg_index, (msg, choice)) in raw_messages
                                .iter()
                                .zip(normalized_choices.iter())
                                .enumerate()
                            {
                                let (attachments, copies) = captured
                                    .prepare_bot_outbox_attachments(
                                        &context.execution.session_id,
                                        &msg.attachments,
                                        &call_digest,
                                        msg_index,
                                        at,
                                    )
                                    .await
                                    .map_err(ToolError::Failed)?;
                                pending_copies.extend(copies);
                                recorded.push(RecordedBotMessage {
                                    text: msg.text.clone(),
                                    attachments,
                                    choices: choice.clone(),
                                });
                            }
                            let writer = captured
                                .store
                                .data_writer()
                                .map_err(|e| ToolError::Failed(e.to_string()))?;
                            captured
                                .bot
                                .append(
                                    writer,
                                    captured.durable.artifacts(),
                                    pending_copies,
                                    &context.execution.session_id,
                                    &context.execution.turn_id,
                                    proactive,
                                    &message_id,
                                    &fingerprint,
                                    recorded,
                                    at as i64,
                                    publication,
                                )
                                .await?
                        };
                        let (count, updated_choices, duplicate) = match appended {
                            Appended::Recorded {
                                count,
                                updated_choices,
                            } => (count, updated_choices, false),
                            Appended::Duplicate {
                                count,
                                updated_choices,
                            } => (count, updated_choices, true),
                        };
                        if let Some(decision) = discovery {
                            captured.record_discovery_decision(&context, &decision.record, &decision.reason, Some(&message_id)).await
                                .map_err(|error| ToolError::OutcomeUnknown(format!("SendUser was recorded; discovery decision acknowledgement failed: {error}")))?;
                        }
                        let text = if duplicate {
                            if updated_choices > 0 && count == 0 {
                                format!(
                                    "Already updated: {updated_choices} open choice card(s) with messageId {message_id}. Nothing was changed again."
                                )
                            } else if updated_choices > 0 {
                                format!(
                                    "Already sent: {count} message(s) and updated {updated_choices} choice card(s) with messageId {message_id}. Nothing was sent again."
                                )
                            } else {
                                format!(
                                    "Already sent: {count} message(s) with messageId {message_id}. Nothing was sent again."
                                )
                            }
                        } else if updated_choices > 0 && count == 0 {
                            format!("Updated {updated_choices} open choice card(s) in place.")
                        } else if updated_choices > 0 {
                            format!(
                                "Sent {count} message(s) and updated {updated_choices} open choice card(s) in place."
                            )
                        } else {
                            format!("Sent {count} message(s) to the user.")
                        };
                        let mut payload = serde_json::json!({
                            "messageId": message_id,
                            "count": count,
                            "duplicate": duplicate,
                        });
                        if updated_choices > 0 {
                            payload["updatedChoices"] = serde_json::json!(updated_choices);
                        }
                        Ok(ToolSuccess::projected(
                            ToolOutput::Json(payload),
                            DurableToolProjection::Text { text },
                        ))
                    });
                    drop(runs);
                    job.await
                        .map_err(|error| ToolError::OutcomeUnknown(error.to_string()))?
                })
            })
            .presented("maka.agent.Builtin@1/SendUser".into()))
        })
    }
}

impl Owner {
    pub(super) async fn is_proactive_bot_run(
        &self,
        run: maka_agent_facts::durable::RunId,
    ) -> Result<bool, String> {
        use maka_agent_facts::{durable::Trigger, input::RunInput};

        let mut current = run;
        let mut visited = std::collections::BTreeSet::new();
        loop {
            if !visited.insert(current) {
                return Ok(false);
            }
            let Some(view) = self
                .durable
                .find_run(current)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(false);
            };
            let ancestor = match &view.spec.trigger {
                Trigger::ContextCompact | Trigger::HistorySource => return Ok(false),
                Trigger::Continuation { source } | Trigger::CheckpointHandoff { source } => {
                    Some(*source)
                }
                Trigger::Schedule { .. } | Trigger::Goal { .. } | Trigger::Message { .. } => {
                    let rooted = !matches!(view.spec.trigger, Trigger::Message { .. });
                    let input: RunInput = self
                        .run_content(view.run, &view.spec.input)
                        .await
                        .map_err(|error| error.to_string())?;
                    let admitted = match &input {
                        RunInput::Message {
                            source_messages, ..
                        } if !source_messages.is_empty() => source_messages.iter().all(|source| {
                            is_proactive_message_origin(source.message.origin.as_ref())
                        }),
                        _ => rooted,
                    };
                    if !admitted {
                        return Ok(false);
                    }
                    None
                }
            };
            if !self
                .run_steering_is_proactive(view.run, view.external.is_some())
                .await?
            {
                return Ok(false);
            }
            match ancestor {
                Some(source) => current = source,
                None => return Ok(true),
            }
        }
    }

    async fn run_steering_is_proactive(
        &self,
        run: maka_agent_facts::durable::RunId,
        external: bool,
    ) -> Result<bool, String> {
        use maka_agent_facts::{durable::RequestSpec, message::RootSourceMessage};
        use maka_agent_state::external_steering::ExternalSteeringSpec;

        // find_run loads a sparse frontier that omits closed steps; query agent_steps
        // directly so mid-run human steering on any historical or ancestor step is never missed.
        for request_ref in self
            .durable
            .step_requests(run)
            .await
            .map_err(|error| error.to_string())?
        {
            let request: RequestSpec = self
                .run_content(run, &request_ref)
                .await
                .map_err(|error| error.to_string())?;
            for steering_ref in &request.steering {
                let source: RootSourceMessage = self
                    .run_content(run, steering_ref)
                    .await
                    .map_err(|error| error.to_string())?;
                if !is_proactive_message_origin(source.message.origin.as_ref()) {
                    return Ok(false);
                }
            }
        }
        if !external {
            return Ok(true);
        }
        for descriptor in self
            .durable
            .external_steering_descriptors(run)
            .await
            .map_err(|error| error.to_string())?
        {
            let spec: ExternalSteeringSpec = self
                .run_content(run, &descriptor)
                .await
                .map_err(|error| error.to_string())?;
            for entry in &spec.sources {
                let source: RootSourceMessage = self
                    .run_content(run, &entry.source)
                    .await
                    .map_err(|error| error.to_string())?;
                if !is_proactive_message_origin(source.message.origin.as_ref()) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Only steering committed for this logical Run can affect its next step.
    async fn has_steering_for(&self, context: &ToolCallContext) -> Result<bool, String> {
        let queue = self
            .durable
            .queue()
            .steering(
                context.execution.session_id.clone(),
                context.execution.run_id,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(!queue.entries.is_empty())
    }
    pub(super) async fn check_bot_invocation(
        &self,
        context: &ToolCallContext,
    ) -> Result<(), String> {
        let execution = &context.execution;
        if self.settings.bot {
            self.bot.load().await.map_err(|error| error.to_string())?;
        }
        if !self.settings.bot
            || !self.bot.is(&execution.session_id)
            || self.session(&execution.session_id).await?.archived
        {
            return Err("bot_unavailable".into());
        }
        let view = self
            .durable
            .frontier(execution.run_id)
            .await
            .map_err(|error| error.to_string())?;
        if view.spec.session_id != execution.session_id
            || view.spec.turn_id != execution.turn_id
            || view.stopped
            || view.terminal.is_some()
        {
            return Err("bot_invocation_closed".into());
        }
        Ok(())
    }
    /// The registered Bot and its ordinary Session publish with the original receipt.
    pub async fn open_bot(
        self: &Arc<Self>,
        input: BotOpen,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<BotOpened>, String> {
        if !self.settings.bot {
            return Ok(NativeMutation::Returned(BotOpened::Rejected {
                reason: BotRejection::Disabled,
            }));
        }
        let guard = Arc::new(self.bot.creation.clone().lock_owned().await);
        let (revision, record) = self
            .bot
            .read::<Record>(RECORD_KEY)
            .await
            .map_err(|error| error.to_string())?;
        self.bot.observe(Registration {
            revision,
            session: record.as_ref().map(|record| record.session_id.clone()),
        });
        if let Some(record) = record {
            match self.session(&record.session_id).await {
                Ok(session) if !session.archived => {
                    return Ok(NativeMutation::Returned(BotOpened::Opened {
                        session_id: record.session_id,
                        created: false,
                    }));
                }
                Ok(_) => {}
                Err(error) if error == "agent_session_unavailable" => {}
                Err(error) => return Err(error),
            }
        }
        let _ = input.workspace;
        let Some(workspace) = self.default_bot_workspace().await? else {
            return Ok(NativeMutation::Returned(BotOpened::Rejected {
                reason: BotRejection::NoWorkspace,
            }));
        };
        let mine = self.operation_id(operation);
        let marker_key = former_key(&mine);
        let marker = self
            .bot
            .storage
            .read(marker_key.clone())
            .await
            .map_err(|error| error.to_string())?
            .map(|record| record.revision);
        let mutations = vec![
            Bot::mutation(RECORD_KEY.into(), revision, &Record { session_id: mine })
                .map_err(|error| error.to_string())?,
            Mutation {
                key: marker_key,
                expected_revision: marker,
                data: Data::Present(serde_json::json!({})),
            },
        ];
        let create = Create {
            host_capabilities: Default::default(),
            incognito: false,
            kind: SessionKind::Agent,
            role: None,
            role_location: None,
            backend: None,
            automatic_title: false,
            tools: None,
            system_prompt: None,
            title: input.title.unwrap_or_else(|| "Bot".into()),
            labels: vec![],
            workspace,
        };
        let operation = operation.clone();
        self.resource_work(scope, move |owner, scope| {
            Box::pin(async move {
                owner
                    .create_inner(
                        create,
                        &operation,
                        &scope,
                        creation::Purpose::Bot { guard, mutations },
                    )
                    .await
                    .map(creation::PreparedCreation::into_bot)
            })
        })
        .await
    }
    /// The Host's default workspace directory for the Bot: always the user's home directory,
    /// without falling back to filesystem roots.
    async fn default_bot_workspace(&self) -> Result<Option<WorkspaceSelection>, String> {
        let Some(home) = self
            .settings
            .assistant
            .as_ref()
            .and_then(|assistant| assistant.home.as_deref())
            .map(std::path::PathBuf::from)
            .or_else(|| self.home.clone())
        else {
            return Ok(None);
        };
        let Some(home_str) = home.to_str() else {
            return Ok(None);
        };
        let excluded = self.private_exclusions()?;
        Ok(
            workspace::observed(home_str, self.home.as_deref(), &excluded)
                .await?
                .map(|located| WorkspaceSelection::Directory { path: located.path }),
        )
    }
    /// The Bot uses the available coordination tools within its Session's explicit
    /// ceiling. Admitted work retains the authority captured for it.
    pub(super) fn admitted_tools(
        &self,
        session: &str,
        configured: &Option<Vec<String>>,
    ) -> Option<Vec<String>> {
        let selected = if self.settings.bot && self.bot.is(session) {
            Some(
                COORDINATION_TOOLS
                    .iter()
                    .filter(|name| {
                        self.tools.contains(name)
                            && configured
                                .as_ref()
                                .is_none_or(|allowed| allowed.iter().any(|tool| tool == *name))
                    })
                    .map(|name| (*name).to_owned())
                    .collect(),
            )
        } else {
            configured.clone()
        };
        intersect_tools(
            selected,
            self.store
                .checkpoint_execution()
                .and_then(|e| e.grant().permissions.tools.clone()),
        )
    }
    /// Whether a non-Bot session carries inherited Bot history (`SendUser` / `sleep`):
    /// either it is a restored former Bot itself, or any ancestor along its bounded
    /// lineage chain (fork-of-fork / revision) is or was a Bot.
    async fn inherits_bot_history(&self, session: &str) -> Result<bool, String> {
        const MAX_LINEAGE_HOPS: usize = 32;
        if self.has_bot_history(session).await? {
            return Ok(true);
        }
        let catalog = self.canonical_catalog()?;
        let mut visited = std::collections::HashSet::new();
        let mut current = session.to_owned();
        visited.insert(current.clone());
        for _ in 0..MAX_LINEAGE_HOPS {
            let Some(lineage) = catalog
                .lineage(&current)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(false);
            };
            let next = match lineage {
                maka_agent_facts::session::Lineage::Branch { origin } => origin.parent_session_id,
                maka_agent_facts::session::Lineage::Revision {
                    parent_session_id,
                    branch,
                    ..
                } => branch
                    .map(|origin| origin.parent_session_id)
                    .unwrap_or(parent_session_id),
            };
            if !visited.insert(next.clone()) || !self.owns(&next) {
                return Ok(false);
            }
            if self.has_bot_history(&next).await? {
                return Ok(true);
            }
            current = next;
        }
        Ok(false)
    }

    /// Append the Bot's standing instructions to the behavior frozen for a message
    /// admitted to the Bot Session, or clarify direct-reply behavior for sessions
    /// that inherited Bot history (`SendUser` / `sleep`), including restored former
    /// Bots and nested forks.
    pub(super) async fn bot_behavior(
        &self,
        session: &str,
        behavior: Option<maka_agent_facts::execution::SystemPrompt>,
        snapshot: &RuntimePolicySnapshot,
        language: Language,
        held: Option<&[String]>,
        modalities: Option<maka_agent_facts::configuration::InputModalities>,
    ) -> Result<Option<maka_agent_facts::execution::SystemPrompt>, String> {
        if !self.settings.bot {
            return Ok(behavior);
        }
        let text = if self.bot.is(session) {
            // The instructions name only what the Session really holds.
            bot_prompt(language, held.unwrap_or_default(), modalities)
        } else if self.inherits_bot_history(session).await? {
            "Earlier turns in this conversation came from a Bot session that used SendUser and sleep. This session is an ordinary conversation: reply directly to the user in plain text and do not call SendUser or sleep.".to_owned()
        } else {
            return Ok(behavior);
        };
        Ok(Some(match behavior {
            Some(mut prompt) => {
                prompt.text = format!("{}\n\n{text}", prompt.text);
                prompt
            }
            None => {
                let mut source = self.revision.clone();
                source.kind = maka_agent_facts::composition::SourceKind::PromptSection;
                maka_agent_facts::execution::SystemPrompt {
                    text,
                    policy_revision: snapshot.revision,
                    sources: vec![source],
                }
            }
        }))
    }
    pub fn bot_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.bot.changed.subscribe()
    }
    pub async fn mark_bot_read(&self, input: BotMarkRead) -> Result<BotOutbox, String> {
        if !self.owns(&input.session_id) || !self.bot.is_or_was(&input.session_id).await? {
            return Err("bot_session_unavailable".into());
        }
        let head = self
            .bot
            .read::<Head>(&head_key(&input.session_id))
            .await
            .map_err(|error| error.to_string())?
            .1
            .unwrap_or_default()
            .through;
        if input.through > head {
            return Err("bot_read_beyond_head".into());
        }
        self.bot
            .mark_read(&input.session_id, input.through)
            .await
            .map_err(|error| error.to_string())?;
        self.bot_outbox(&BotOutboxRead {
            session_id: Some(input.session_id),
            after: 0,
            limit: 0,
        })
        .await
    }
    pub(crate) async fn is_bot_session(&self, session: &str) -> Result<bool, String> {
        if !self.settings.bot {
            return Ok(false);
        }
        self.bot.load().await.map_err(|error| error.to_string())?;
        Ok(self.bot.is(session))
    }
    pub(crate) async fn has_bot_history(&self, session: &str) -> Result<bool, String> {
        self.bot.is_or_was(session).await
    }

    /// Sanitized `SendUser` previews (<= 96 bytes) keyed by `turn_id` for sessions that
    /// render in Bot view: the active Bot or an archived former Bot. Ordinary sessions
    /// and restored former Bots return empty without scanning the outbox or calling `load()`.
    pub(crate) async fn bot_turn_landmark_labels(
        &self,
        session: &str,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<HashMap<String, String>, String> {
        if stop.is_cancelled() {
            return Err("bot landmark scan cancelled".into());
        }
        if !self.bot.is(session) {
            if !self.bot.is_or_was(session).await? {
                return Ok(HashMap::new());
            }
            if !self.session(session).await?.archived {
                return Ok(HashMap::new());
            }
        }
        self.bot.landmark_labels(session, stop).await
    }

    pub async fn bot_outbox(&self, input: &BotOutboxRead) -> Result<BotOutbox, String> {
        self.bot.load().await.map_err(|error| error.to_string())?;
        let session_id = self.bot.session();
        let target = input.session_id.clone().or_else(|| session_id.clone());
        let is_bot = match &target {
            Some(session) => self.bot.is_or_was(session).await?,
            None => false,
        };
        let (head, messages, more) = match target.as_ref().filter(|_| is_bot) {
            Some(session) => self
                .bot
                .page(session, input.after, (input.limit as usize).min(PAGE))
                .await
                .map_err(|error| error.to_string())?,
            None => (Head::default(), vec![], false),
        };
        let through = head.through;
        let next_after = more
            .then(|| messages.last().map(|message| message.sequence))
            .flatten();
        let (read_through, preview) = match target.as_ref().filter(|_| is_bot) {
            Some(session) => {
                let read = self
                    .bot
                    .read::<Head>(&read_key(session))
                    .await
                    .map_err(|error| error.to_string())?
                    .1
                    .unwrap_or_default()
                    .through
                    .min(through);
                let latest = self
                    .bot
                    .read::<BotMessage>(&message_key(session, through))
                    .await
                    .map_err(|error| error.to_string())?
                    .1;
                (
                    read,
                    latest.map_or_else(String::new, |message| preview_message(&message)),
                )
            }
            None => (0, String::new()),
        };
        let open_choices = match target.as_ref().filter(|_| is_bot) {
            Some(session) => self
                .bot
                .open_choices(session)
                .await
                .map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        let choice_resolutions = if !head.choice_resolutions.is_empty() {
            head.choice_resolutions
        } else {
            head.choice_resolution.clone().into_iter().collect()
        };
        Ok(BotOutbox {
            enabled: self.settings.bot,
            session_id,
            is_bot,
            read_through,
            preview,
            through,
            discovery_link: head.discovery_link,
            choice_resolution: head.choice_resolution,
            choice_resolutions,
            choice_updates: head.choice_updates,
            open_choices,
            messages,
            next_after,
        })
    }
}

pub(super) fn preview_message(message: &BotMessage) -> String {
    let text = preview(&message.text);
    if !text.is_empty() {
        return text;
    }
    if let Some(choices) = &message.choices {
        let prompt = preview(&choices.prompt);
        if !prompt.is_empty() {
            return prompt;
        }
    }
    match message.attachments.as_slice() {
        [] => String::new(),
        [only] => preview(&format!("[{}]", only.name)),
        [first, rest @ ..] => preview(&format!("[{} +{}]", first.name, rest.len())),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotLandmarkAttachment {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotLandmarkChoice {
    prompt: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BotLandmarkEntry {
    #[serde(default)]
    sequence: u64,
    text: String,
    #[serde(default)]
    attachments: Vec<BotLandmarkAttachment>,
    #[serde(default)]
    choices: Option<BotLandmarkChoice>,
    #[serde(default)]
    turn_id: Option<String>,
}

fn landmark_preview_fields(
    text: &str,
    choice_prompt: Option<&str>,
    attachments: &[BotLandmarkAttachment],
) -> String {
    let mut summary = preview(text);
    if summary.is_empty()
        && let Some(prompt) = choice_prompt
    {
        summary = preview(prompt);
    }
    if summary.is_empty() {
        summary = match attachments {
            [] => String::new(),
            [only] => preview(&format!("[{}]", only.name)),
            [first, rest @ ..] => preview(&format!("[{} +{}]", first.name, rest.len())),
        };
    }
    summary[..summary.floor_char_boundary(summary.len().min(96))]
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn preview(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

/// What the standing instructions may claim, keyed by the tools that grant it.
/// An ability is named only if the Bot Session really holds one of its tools,
/// so the instructions never promise a tool that is not there.
struct Ability {
    tools: &'static [&'static str],
    render: fn(Language, &str) -> String,
}

const ABILITIES: &[Ability] = &[
    Ability {
        tools: &["DiscoveryMemory"],
        render: |language, _| {
            maka_agent_facts::i18n::bot::ability_discovery_memory(language).to_owned()
        },
    },
    Ability {
        tools: &["ScheduledTask"],
        render: |language, _| {
            maka_agent_facts::i18n::bot::ability_scheduled_task(language).to_owned()
        },
    },
    Ability {
        tools: &["CreateGoal", "GetGoal", "GoalStatus"],
        render: |language, members| maka_agent_facts::i18n::bot::ability_goals(language, members),
    },
    Ability {
        tools: &["Recall", "RecallMaterial", "RecallMore"],
        render: |language, _| maka_agent_facts::i18n::bot::ability_recall(language).to_owned(),
    },
    Ability {
        tools: &["RememberConversation", "RequestMemoryExtraction"],
        render: |language, members| maka_agent_facts::i18n::bot::ability_memory(language, members),
    },
    Ability {
        tools: &["NoteSearch", "NoteRead", "NotePatch"],
        render: |language, members| maka_agent_facts::i18n::bot::ability_notes(language, members),
    },
    Ability {
        tools: &["todo_read", "todo_write"],
        render: |language, members| {
            maka_agent_facts::i18n::bot::ability_checklist(language, members)
        },
    },
    Ability {
        tools: &["SessionList", "SessionRead"],
        render: |language, members| {
            maka_agent_facts::i18n::bot::ability_inspect_sessions(language, members)
        },
    },
    Ability {
        tools: &["Read"],
        render: |_, members| {
            format!(
                "{members} (read Session attachments and maka:// resources only, never workspace disk paths)"
            )
        },
    },
    Ability {
        tools: &["VideoView"],
        render: |_, members| {
            format!(
                "{members} (inspect video attachments and maka:// video resources frame-by-frame)"
            )
        },
    },
    Ability {
        tools: &["AgentRole"],
        render: |language, members| {
            maka_agent_facts::i18n::bot::ability_agent_role(language, members)
        },
    },
    Ability {
        tools: &["ModelList"],
        render: |language, members| {
            maka_agent_facts::i18n::bot::ability_model_list(language, members)
        },
    },
    Ability {
        tools: &[
            "SessionCreate",
            "SessionSend",
            "SessionRespond",
            "SessionStop",
            "SessionManage",
        ],
        render: |language, members| {
            maka_agent_facts::i18n::bot::ability_session_control(language, members)
        },
    },
    Ability {
        tools: &["Skill", "SkillSearch"],
        render: |language, members| maka_agent_facts::i18n::bot::ability_skills(language, members),
    },
    Ability {
        tools: &[
            settings_tools::GET,
            settings_tools::UPDATE,
            super::quick_tools_tools::GET,
            super::quick_tools_tools::UPDATE,
        ],
        render: |language, members| {
            maka_agent_facts::i18n::bot::ability_settings(language, members)
        },
    },
];

fn bot_video_view_usable(
    held: &[String],
    modalities: Option<maka_agent_facts::configuration::InputModalities>,
) -> bool {
    held.iter().any(|h| h == "VideoView") && modalities.is_none_or(|m| m.image && !m.video)
}

fn bot_modality_guidance(
    held: &[String],
    modalities: Option<maka_agent_facts::configuration::InputModalities>,
) -> String {
    let has = |name: &str| held.iter().any(|h| h == name);
    let has_read = has("Read");
    let video_view_usable = bot_video_view_usable(held, modalities);
    let has_sessions = has("SessionCreate") && has("SessionSend");
    let has_model_list = has("ModelList");
    let mut sentences = Vec::new();

    if let Some(m) = modalities {
        let mut supported = Vec::new();
        let mut unsupported = Vec::new();
        for (ok, label) in [
            (m.image, "images"),
            (m.audio, "audio"),
            (m.video, "video"),
            (m.pdf, "PDF"),
        ] {
            if ok {
                supported.push(label);
            } else {
                unsupported.push(label);
            }
        }
        if !supported.is_empty() && !unsupported.is_empty() {
            sentences.push(format!(
                "Your current model natively accepts {} inputs, but not {}.",
                supported.join(", "),
                unsupported.join(", "),
            ));
        } else if supported.is_empty() {
            sentences.push(
                "Your current model accepts text only (no native image, audio, video, or PDF input)."
                    .to_owned(),
            );
        }
        if video_view_usable {
            let inspection = if m.audio {
                "timestamped frames and audio"
            } else {
                "timestamped frames"
            };
            sentences.push(format!(
                "For video attachments or worker video artifacts, call VideoView with the attachment:<id> or maka://session/<id>/attachments/<id> reference to inspect {inspection}.",
            ));
        }
        let non_video_unsupported: Vec<&str> = [
            (!m.image, "images"),
            (!m.audio, "audio"),
            (!m.pdf, "PDF"),
            (!m.video && !video_view_usable, "video"),
        ]
        .into_iter()
        .filter_map(|(missing, label)| missing.then_some(label))
        .collect();
        if !non_video_unsupported.is_empty() && has_sessions && has_model_list {
            sentences.push(format!(
                "When you need to inspect {} that your current model cannot read directly, pick a model with that modality via ModelList and delegate with SessionCreate + SessionSend passing the attachment reference in attachments.",
                non_video_unsupported.join("/"),
            ));
        }
    }

    if has_sessions {
        if has_read {
            sentences.push(
                "Worker completion notices include produced artifacts (maka://session/<worker>/attachments/<id>); inspect them with Read or deliver them directly to the user via SendUser attachments."
                    .to_owned(),
            );
            sentences.push(
                "Read is scoped to Session resources only; when the user quotes or references local workspace files (including Stage selections), delegate reading or editing those workspace paths to a worker via SessionCreate + SessionSend."
                    .to_owned(),
            );
        } else {
            sentences.push(
                "Worker completion notices include produced artifacts (maka://session/<worker>/attachments/<id>); deliver them directly to the user via SendUser attachments, and delegate local workspace files or Stage file quotes to a worker via SessionCreate + SessionSend."
                    .to_owned(),
            );
        }
    }

    if sentences.is_empty() {
        String::new()
    } else {
        format!(" {}", sentences.join(" "))
    }
}

/// The Bot's standing instructions for the tools the Session actually holds.
/// `held` is the Session's tool list; `SendUser` and `sleep` come from identity.
pub(super) fn bot_prompt(
    language: Language,
    held: &[String],
    modalities: Option<maka_agent_facts::configuration::InputModalities>,
) -> String {
    let has = |names: &[&str]| {
        names
            .iter()
            .any(|name| held.iter().any(|held| held == name))
    };
    let video_view_usable = bot_video_view_usable(held, modalities);
    let mut tools = vec![maka_agent_facts::i18n::bot::ability_send_user(language).to_owned()];
    tools.extend(
        ABILITIES
            .iter()
            .filter(|ability| {
                has(ability.tools) && (ability.tools != ["VideoView"] || video_view_usable)
            })
            .map(|ability| {
                let members: Vec<&str> = ability
                    .tools
                    .iter()
                    .copied()
                    .filter(|name| held.iter().any(|held| held == name))
                    .collect();
                (ability.render)(language, &members.join(" / "))
            }),
    );
    tools.push(maka_agent_facts::i18n::bot::ability_sleep(language).to_owned());

    let sessions = has(&["SessionCreate"]) && has(&["SessionSend"]);
    let schedules = has(&["ScheduledTask"]);
    let skills = has(&["Skill", "SkillSearch"]);
    let has_settings_get = has(&[settings_tools::GET]);
    let has_settings_update = has(&[settings_tools::UPDATE]);
    let has_quick_tools_get = has(&[super::quick_tools_tools::GET]);
    let has_quick_tools_update = has(&[super::quick_tools_tools::UPDATE]);

    let tools_list = tools.join(maka_agent_facts::i18n::bot::list_separator(language));
    let mut text = maka_agent_facts::i18n::bot::prompt_intro(language, &tools_list);
    if !sessions {
        text.push_str(maka_agent_facts::i18n::bot::prompt_no_delegation(language));
    } else {
        text.push_str(maka_agent_facts::i18n::bot::prompt_delegation(language));
    }
    if skills {
        text.push_str(maka_agent_facts::i18n::bot::prompt_skills(language));
    }
    if schedules {
        text.push_str(maka_agent_facts::i18n::bot::prompt_schedules(language));
    }
    if has_settings_get {
        let read_tools = if has_quick_tools_get {
            format!(
                "{} / {}",
                settings_tools::GET,
                super::quick_tools_tools::GET
            )
        } else {
            settings_tools::GET.to_owned()
        };
        let features = if has_quick_tools_get {
            maka_agent_facts::i18n::bot::prompt_settings_features_with_quick_tools(language)
        } else {
            maka_agent_facts::i18n::bot::prompt_settings_features(language)
        };
        if has_settings_update {
            let update_tools = if has_quick_tools_get && has_quick_tools_update {
                format!(
                    "{} / {}",
                    settings_tools::UPDATE,
                    super::quick_tools_tools::UPDATE
                )
            } else {
                settings_tools::UPDATE.to_owned()
            };
            text.push_str(&maka_agent_facts::i18n::bot::prompt_settings_guide(
                language,
                features,
                &read_tools,
                &update_tools,
            ));
        } else {
            text.push_str(
                &maka_agent_facts::i18n::bot::prompt_settings_guide_readonly(
                    language,
                    features,
                    &read_tools,
                ),
            );
        }
    }
    if has(&["DiscoveryMemory"]) {
        text.push_str(maka_agent_facts::i18n::bot::prompt_discovery_memory(
            language,
        ));
    }
    text.push_str(" When you genuinely need a user decision or a human action, surface it with a SendUser `choices` card using a stable semantic `id` and 1-8 options instead of burying it in prose. Never put pure FYI updates, completed work, or open-ended small talk into `choices`. When facts change, refresh the open card in place with ChoiceStatus (`action: \"update\"`), and as soon as external events or a user reply make an open card obsolete, silently close it with ChoiceStatus (`action: \"dismiss\"`). Open cards stay visible in the user's pinned action queue, so do not nag in chat unless urgency or material facts change.");
    text.push_str(&bot_modality_guidance(held, modalities));
    text.push_str(maka_agent_facts::i18n::bot::prompt_ending(language));
    text
}

fn send_user_fingerprint(
    messages: &[SendUserMessage],
    normalized_choices: &[Option<choices::NormalizedChoiceInput>],
    discovery: &Option<DiscoveryDecision>,
) -> Result<String, serde_json::Error> {
    let has_choices = normalized_choices.iter().any(Option::is_some);
    let has_attachments = messages.iter().any(|m| !m.attachments.is_empty());
    let bytes = if has_choices {
        let canonical: Vec<(&str, &[String], Option<&choices::NormalizedChoiceInput>)> = messages
            .iter()
            .zip(normalized_choices.iter())
            .map(|(m, c)| (m.text.as_str(), m.attachments.as_slice(), c.as_ref()))
            .collect();
        serde_json::to_vec(&(&canonical, discovery))?
    } else if has_attachments {
        // Keep byte-for-byte parity with legacy attachment SendUser calls stored before `choices`.
        serde_json::to_vec(&(messages, discovery))?
    } else {
        let texts: Vec<&str> = messages.iter().map(|m| m.text.as_str()).collect();
        if discovery.is_some() {
            serde_json::to_vec(&(&texts, discovery))?
        } else {
            serde_json::to_vec(&texts)?
        }
    };
    Ok(hex::encode(Sha256::digest(bytes)))
}

fn invalid(error: impl std::fmt::Display) -> ToolRejection {
    ToolRejection::InvalidInput {
        message: error.to_string(),
    }
}
fn storage(error: StoreError) -> ToolError {
    match error {
        StoreError::OutcomeUnknown(message) => ToolError::OutcomeUnknown(message),
        other => ToolError::Failed(other.to_string()),
    }
}

#[cfg(test)]
mod prompt_tests {
    use super::*;

    fn held(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn bot_prompt_guides_live_settings_and_channels_only_when_held() {
        let full = held(&[
            settings_tools::GET,
            settings_tools::UPDATE,
            super::super::quick_tools_tools::GET,
            super::super::quick_tools_tools::UPDATE,
        ]);
        let en = bot_prompt(Language::EN, &full, None);
        assert!(en.contains("Quick Tools"), "{en}");
        assert!(en.contains("SettingsGet / QuickToolsSettingsGet"), "{en}");
        assert!(
            en.contains("SettingsUpdate / QuickToolsSettingsUpdate"),
            "{en}"
        );
        assert!(en.contains("Settings → Channels"), "{en}");

        let zh = bot_prompt(Language::ZH_CN, &full, None);
        assert!(zh.contains("快捷工具"), "{zh}");
        assert!(zh.contains("SettingsGet / QuickToolsSettingsGet"), "{zh}");
        assert!(
            zh.contains("SettingsUpdate / QuickToolsSettingsUpdate"),
            "{zh}"
        );
        assert!(zh.contains("设置 → 通道"), "{zh}");

        let de = bot_prompt(Language::DE, &full, None);
        assert!(de.contains("Schnelltools"), "{de}");
        let zh_tw = bot_prompt(Language::ZH_TW, &full, None);
        assert!(zh_tw.contains("快速工具"), "{zh_tw}");

        let settings_only = bot_prompt(
            Language::EN,
            &held(&[settings_tools::GET, settings_tools::UPDATE]),
            None,
        );
        assert!(settings_only.contains("SettingsGet"), "{settings_only}");
        assert!(settings_only.contains("SettingsUpdate"), "{settings_only}");
        assert!(
            settings_only.contains("Settings → Channels"),
            "{settings_only}"
        );
        assert!(!settings_only.contains("Quick Tools"), "{settings_only}");
        assert!(
            !settings_only.contains("QuickToolsSettings"),
            "{settings_only}"
        );

        let readonly = bot_prompt(Language::EN, &held(&[settings_tools::GET]), None);
        assert!(readonly.contains("SettingsGet"), "{readonly}");
        assert!(readonly.contains("Settings → Channels"), "{readonly}");
        assert!(!readonly.contains("Quick Tools"), "{readonly}");
        assert!(!readonly.contains("SettingsUpdate"), "{readonly}");
        assert!(!readonly.contains("QuickToolsSettings"), "{readonly}");

        let mismatched_update = bot_prompt(
            Language::EN,
            &held(&[settings_tools::GET, super::super::quick_tools_tools::UPDATE]),
            None,
        );
        assert!(
            mismatched_update.contains("SettingsGet"),
            "{mismatched_update}"
        );
        assert!(
            mismatched_update.contains("Settings → Channels"),
            "{mismatched_update}"
        );
        assert!(
            !mismatched_update.contains("Quick Tools"),
            "{mismatched_update}"
        );
        assert!(
            !mismatched_update.contains("via QuickToolsSettingsUpdate"),
            "{mismatched_update}"
        );

        let quick_tools_only = bot_prompt(
            Language::EN,
            &held(&[super::super::quick_tools_tools::GET]),
            None,
        );
        assert!(
            quick_tools_only.contains("QuickToolsSettingsGet"),
            "{quick_tools_only}"
        );
        assert!(
            !quick_tools_only.contains("Settings → Channels"),
            "{quick_tools_only}"
        );
        assert!(
            !quick_tools_only.contains("live state"),
            "{quick_tools_only}"
        );

        let without_settings = bot_prompt(Language::EN, &held(&["ScheduledTask"]), None);
        assert!(
            !without_settings.contains("Settings → Channels"),
            "{without_settings}"
        );
        assert!(
            !without_settings.contains("SettingsGet"),
            "{without_settings}"
        );
        assert!(
            !without_settings.contains("SettingsUpdate"),
            "{without_settings}"
        );

        let ordinary = maka_assistant::prompt::compose(
            maka_agent_ports::preferences::Snapshot {
                revision: 0,
                personalization: Default::default(),
                workspace_instructions: false,
            },
            Language::EN,
            "",
        );
        assert!(!ordinary.text.contains("SendUser"), "{}", ordinary.text);
        assert!(
            !ordinary.text.contains("Settings → Channels"),
            "{}",
            ordinary.text
        );
    }

    #[test]
    fn bot_prompt_surfaces_modalities_video_view_and_stage_routing_only_when_relevant() {
        use maka_agent_facts::configuration::InputModalities;
        let full_tools = held(&[
            "Read",
            "VideoView",
            "ModelList",
            "SessionCreate",
            "SessionSend",
        ]);
        let image_only = InputModalities {
            image: true,
            audio: false,
            video: false,
            pdf: false,
        };
        let prompt = bot_prompt(Language::EN, &full_tools, Some(image_only));
        assert!(
            prompt.contains("natively accepts images inputs, but not audio, video, PDF"),
            "{prompt}"
        );
        assert!(prompt.contains("call VideoView"), "{prompt}");
        assert!(prompt.contains("inspect timestamped frames."), "{prompt}");
        assert!(!prompt.contains("with audio"), "{prompt}");
        assert!(prompt.contains("inspect audio/PDF"), "{prompt}");
        assert!(prompt.contains("via ModelList"), "{prompt}");
        assert!(
            prompt.contains("Read is scoped to Session resources only"),
            "{prompt}"
        );
        assert!(prompt.contains("Stage selections"), "{prompt}");

        let image_and_audio = InputModalities {
            image: true,
            audio: true,
            video: false,
            pdf: false,
        };
        let ia_prompt = bot_prompt(Language::EN, &full_tools, Some(image_and_audio));
        assert!(
            ia_prompt.contains("inspect timestamped frames and audio."),
            "{ia_prompt}"
        );

        let text_only = InputModalities {
            image: false,
            audio: false,
            video: false,
            pdf: false,
        };
        let text_only_prompt = bot_prompt(Language::EN, &full_tools, Some(text_only));
        assert!(
            !text_only_prompt.contains("VideoView"),
            "text-only model must not be told VideoView is available: {text_only_prompt}"
        );
        assert!(
            text_only_prompt.contains("inspect images/audio/PDF/video"),
            "text-only model must delegate video too: {text_only_prompt}"
        );

        let all_modalities = InputModalities {
            image: true,
            audio: true,
            video: true,
            pdf: true,
        };
        let full_modal_prompt = bot_prompt(Language::EN, &full_tools, Some(all_modalities));
        assert!(
            !full_modal_prompt.contains("VideoView"),
            "native-video model must not be advertised VideoView: {full_modal_prompt}"
        );
        assert!(
            !full_modal_prompt.contains("cannot read directly"),
            "{full_modal_prompt}"
        );
        assert!(
            full_modal_prompt.contains("SendUser attachments"),
            "{full_modal_prompt}"
        );

        let minimal = bot_prompt(Language::EN, &held(&["ScheduledTask"]), Some(image_only));
        assert!(!minimal.contains("VideoView"), "{minimal}");
        assert!(!minimal.contains("ModelList"), "{minimal}");
        assert!(!minimal.contains("Stage selections"), "{minimal}");
    }

    #[test]
    fn send_user_fingerprint_preserves_legacy_text_and_attachment_hashes() {
        #[derive(Serialize)]
        struct LegacyMessage {
            text: String,
            attachments: Vec<String>,
        }

        // 1. Legacy plain-text call (without and with discovery)
        let text_msgs = vec![SendUserMessage {
            text: "Hello".into(),
            attachments: Vec::new(),
            choices: None,
        }];
        let legacy_text = hex::encode(Sha256::digest(
            serde_json::to_vec(&vec!["Hello"]).expect("legacy text"),
        ));
        assert_eq!(
            send_user_fingerprint(&text_msgs, &[None], &None).expect("fp"),
            legacy_text
        );

        let discovery = Some(DiscoveryDecision {
            record: "rec-1".into(),
            reason: "important".into(),
        });
        let legacy_text_disc = hex::encode(Sha256::digest(
            serde_json::to_vec(&(&vec!["Hello"], &discovery)).expect("legacy text+disc"),
        ));
        assert_eq!(
            send_user_fingerprint(&text_msgs, &[None], &discovery).expect("fp"),
            legacy_text_disc
        );

        // 2. Legacy attachment call without choices must remain byte-for-byte identical
        let att_msgs = vec![SendUserMessage {
            text: "See chart".into(),
            attachments: vec!["attachment:att-1".into()],
            choices: None,
        }];
        let legacy_att_msgs = vec![LegacyMessage {
            text: "See chart".into(),
            attachments: vec!["attachment:att-1".into()],
        }];
        let legacy_att_hash = hex::encode(Sha256::digest(
            serde_json::to_vec(&(&legacy_att_msgs, &discovery)).expect("legacy att"),
        ));
        assert_eq!(
            send_user_fingerprint(&att_msgs, &[None], &discovery).expect("fp"),
            legacy_att_hash
        );

        // 3. Choice-bearing call uses normalized choices (whitespace/newline equivalent -> same hash)
        let c1 = choices::validate_and_normalize_choice(&choices::SendUserChoiceInput {
            id: None,
            prompt: "Deploy now?".into(),
            mode: BotChoiceMode::Single,
            options: vec![
                choices::SendUserChoiceOptionInput {
                    id: "yes".into(),
                    label: "Yes".into(),
                    description: None,
                },
                choices::SendUserChoiceOptionInput {
                    id: "no".into(),
                    label: "No".into(),
                    description: None,
                },
            ],
            allow_other: false,
        })
        .unwrap();
        let c2 = choices::validate_and_normalize_choice(&choices::SendUserChoiceInput {
            id: None,
            prompt: "  Deploy\nnow?  ".into(),
            mode: BotChoiceMode::Single,
            options: vec![
                choices::SendUserChoiceOptionInput {
                    id: "yes".into(),
                    label: " Yes ".into(),
                    description: Some("   ".into()),
                },
                choices::SendUserChoiceOptionInput {
                    id: "no".into(),
                    label: "No".into(),
                    description: None,
                },
            ],
            allow_other: false,
        })
        .unwrap();
        let choice_msg = vec![SendUserMessage {
            text: String::new(),
            attachments: Vec::new(),
            choices: None,
        }];
        assert_eq!(
            send_user_fingerprint(&choice_msg, &[Some(c1)], &None).expect("fp1"),
            send_user_fingerprint(&choice_msg, &[Some(c2)], &None).expect("fp2")
        );
    }

    #[test]
    fn landmark_preview_message_caps_utf8_bytes_and_falls_back_to_attachments() {
        let long_cjk = format!("## 调研报告\n\n{}", "核心指标分析".repeat(20));
        let preview = landmark_preview_fields(&long_cjk, None, &[]);
        assert!(
            preview.len() <= 96,
            "byte length exceeded 96: {}",
            preview.len()
        );
        assert!(preview.starts_with("## 调研报告 核心指标分析"));

        let attachments = vec![
            BotLandmarkAttachment {
                name: "summary.pdf".into(),
            },
            BotLandmarkAttachment {
                name: "chart.png".into(),
            },
        ];
        assert_eq!(
            landmark_preview_fields("   \n\t  ", Some("Deploy to staging?"), &attachments),
            "Deploy to staging?"
        );
        assert_eq!(
            landmark_preview_fields("   \n\t  ", None, &attachments),
            "[summary.pdf +1]"
        );
    }

    #[tokio::test]
    async fn bot_landmarks_respect_archived_vs_restored_former_bot_and_cancellation() {
        use maka_agent_facts::{
            durable::{
                BackendSpec, Budget, Fact, RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION,
                Terminal, Trigger, UnixMillis,
            },
            execution::{CollaborationMode, ModelBinding},
            input::{DeliveredMessage, MessageInput, RunInput},
            message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
        };
        use maka_agent_state::{Admission, Change, ContentBlob, DriverDomain};
        use maka_capabilities::call::Identity;
        use maka_event_log::{
            ROOT_MIGRATIONS, RootStore,
            root::{RootNamespaces, RootOwner},
        };
        use maka_host_runtime::application::{
            Attachments, NativeActivation, NativeRegistry, NativeServices,
            host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
        };
        use maka_packages::Package;
        use maka_plugin_core::{
            contract::{Availability, Cardinality, Export, Import},
            operation::{OperationOutcome, OperationResult, Receipt},
            package::{Declaration, EntryDeclaration, Implementation},
        };
        use serde_json::{Value, json};
        use std::collections::BTreeMap;
        use tokio::sync::Mutex;
        use tokio_util::sync::CancellationToken;

        fn test_pkg(id: &str, declaration: Declaration) -> Package {
            let manifest = json!({
                "schemaVersion": 1,
                "id": id,
                "displayName": id,
                "description": "test",
                "application": declaration,
            });
            let files = BTreeMap::from([(
                "maka.extension.json".into(),
                serde_json::to_vec(&manifest).expect("manifest json"),
            )]);
            Package::new(files).expect("test package")
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root_store = Arc::new(
            RootStore::open(root_owner, &migrations)
                .await
                .expect("open root store"),
        );
        let data = root_store.data_writer().expect("data writer");
        let state = maka_agent_state::Store::new(
            data.clone(),
            DriverDomain::new(data).expect("driver domain"),
        )
        .expect("agent state");

        let (tx, rx) = tokio::sync::oneshot::channel::<NativeServices>();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let mut native = NativeRegistry::default();
        crate::provide(
            &mut native,
            Arc::new(maka_providers::catalog::Catalog::new(
                maka_providers::catalog::Snapshot::bundled().expect("bundled catalog"),
            )),
            state.clone(),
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

        let agent_pkg = test_pkg(
            "test.agent",
            Declaration {
                host: Some(EntryDeclaration {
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
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let gateway_pkg = test_pkg(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway".into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "agent".into(),
                        Import {
                            contract: crate::contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let deployment = Uuid::new_v4();
        let gateway_key = Uuid::from_u128(1);
        let agent_key = Uuid::from_u128(2);
        let source = root_store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "agent": {
                            "key": agent_key,
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "bot": true,
                                    "permissions": {
                                        "access": "read_only",
                                        "requestPermissions": false
                                    },
                                    "tools": []
                                }
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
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
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": [
                            "openBot",
                            "sessionRead",
                            "changeSession",
                            "history",
                            "historyLandmarks"
                        ],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        root_store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).expect("host config json"),
            )
            .await
            .expect("select launch");

        let host = Host::open_with_options(
            root_store.clone(),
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
        let services = rx.await.expect("gateway services");

        let query = |method: &str, payload: Value| {
            let services = services.clone();
            let method = method.to_owned();
            async move {
                let req = services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("request");
                req.call("agent", 0, method, payload, Attachments::new())
                    .expect("query")
                    .await
                    .expect("reply")
            }
        };
        let mutate = |method: &str, payload: Value| {
            let services = services.clone();
            let method = method.to_owned();
            async move {
                let req = services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("request");
                let reply = req
                    .mutate(
                        "agent",
                        0,
                        method,
                        payload,
                        Uuid::new_v4(),
                        json!({}),
                        Attachments::new(),
                    )
                    .expect("mutate")
                    .await
                    .expect("mutate reply");
                match reply.receipt {
                    Receipt::Recorded {
                        outcome:
                            OperationOutcome::Returned {
                                result: OperationResult::Success { value },
                            },
                        ..
                    } => value,
                    other => panic!("unexpected mutation receipt: {other:?}"),
                }
            }
        };

        // 1. Open active Bot A.
        let opened_a = mutate("openBot", json!({ "title": "Bot A" })).await;
        assert_eq!(opened_a["kind"], "opened", "{opened_a}");
        let bot_a = opened_a["sessionId"].as_str().expect("bot A id").to_owned();

        // Derive Bot A's exact RunOwner + storage prefix from the minted session ID.
        let run_owner: RunOwner = serde_json::from_value(json!({
            "deployment": deployment,
            "namespace": [agent_key],
        }))
        .expect("run owner");
        let prefix = bot_a
            .rsplit_once('_')
            .map(|(head, _)| format!("{head}_"))
            .expect("session prefix");
        let bot_helper = Bot::new(root_store.clone(), prefix);

        // Append one human turn and one async session_completion turn to Bot A's history.
        let empty = ContentBlob::json(&json!({})).unwrap();
        let model_binding = ModelBinding {
            host_root_id: None,
            connection_id: "conn-1".into(),
            connection_slug: "fixture".into(),
            model: "fixture".into(),
        };
        let model_descriptor = ContentBlob::json(&json!({
            "binding": model_binding,
            "thinking_level": null,
            "tool_mode": maka_agent_facts::execution::ToolMode::Direct,
            "editing_tools": null,
            "public_model": null,
            "provider": {
                "packageId": "maka.providers",
                "entryId": "maka.providers",
                "scope": "profile",
                "name": "openai-compatible"
            },
            "route": {
                "adapter": "openai-compatible",
                "protocol": maka_agent_facts::model::request::ProviderKind::Anthropic,
                "base_url": "http://127.0.0.1:1"
            },
            "model_override": null,
            "body_overlay": null
        }))
        .unwrap();
        let append_turn =
            |turn_id: &str, prompt: &str, origin: Option<MessageOrigin>, at_ms: i64| {
                let state = state.clone();
                let bot_a = bot_a.clone();
                let run_owner = run_owner.clone();
                let empty = empty.clone();
                let model_binding = model_binding.clone();
                let model_descriptor = model_descriptor.clone();
                let turn_id = turn_id.to_owned();
                let prompt = prompt.to_owned();
                async move {
                    let input_text = MessageInput::from(prompt);
                    let msg = RootSourceMessage {
                        message: DeliveredMessage {
                            message_id: format!("m-{}", Uuid::new_v4()),
                            submitted_content_digest: input_text.content_digest().unwrap(),
                            content: input_text.clone(),
                            origin,
                        },
                        unprepared_content: input_text,
                        submitted_placement: Placement::CurrentTurn,
                        disposition: MessageDisposition::Steering,
                        submitted_intent: None,
                        from_channel: false,
                    };
                    let input = ContentBlob::json(&RunInput::Message {
                        content: msg.message.content.clone(),
                        request_fingerprint: None,
                        source_messages: vec![msg],
                    })
                    .unwrap();
                    let blob = empty.reference().clone();
                    let spec = RunSpec {
                        schema_version: SCHEMA_VERSION,
                        session_id: bot_a,
                        owner: run_owner,
                        turn_id,
                        origin: RunOrigin::Local,
                        trigger: Trigger::Message {
                            message_id: format!("m-{}", Uuid::new_v4()),
                        },
                        workspace: "/tmp".into(),
                        permission_basis: maka_sandbox::workspace::PermissionBasis {
                            boundary_revision: 1,
                            binding: maka_sandbox::workspace::BindingStamp {
                                id: Uuid::new_v4(),
                                permission_epoch: 1,
                            },
                        },
                        permission_ceiling: maka_sandbox::Permissions {
                            sandbox: maka_sandbox::Sandbox::Disabled,
                            approval: maka_sandbox::Approval::Never,
                        },
                        host_capabilities: Default::default(),
                        network_approval_ceiling: None,
                        filesystem_approval_ceiling: None,
                        backend: BackendSpec::Model {
                            binding: model_binding,
                            descriptor: model_descriptor.reference().clone(),
                        },
                        collaboration: CollaborationMode::Agent,
                        language: Language::EN,
                        tool_discovery: false,
                        allowed_tools: None,
                        mcp_revision: None,
                        compaction_prompt: None,
                        memory_projection: None,
                        memory_admission: Default::default(),
                        automatic_memory_epoch: None,
                        system_prompt: blob.clone(),
                        tool_selection: blob,
                        input: input.reference().clone(),
                        budget: Budget {
                            tokens: None,
                            retries: 2,
                            deadline: None,
                        },
                        budget_basis: None,
                    };
                    let run = RunId::new();
                    let head = state
                        .admit(Admission::with_identity(
                            run,
                            spec,
                            UnixMillis(at_ms),
                            vec![input, empty, model_descriptor],
                        ))
                        .await
                        .unwrap()
                        .head;
                    let claim = state.claim(run).await.unwrap();
                    state
                        .append(
                            &claim,
                            head,
                            vec![Change::new(
                                Fact::RunTerminated {
                                    terminal: Terminal::Completed,
                                    diagnostic: None,
                                },
                                UnixMillis(at_ms + 50),
                            )],
                            Vec::new(),
                        )
                        .await
                        .unwrap();
                }
            };

        append_turn("t-human", "Kick off research", None, 2_000).await;
        append_turn(
            "t-async",
            "[Host internal] session_completion wake-up prompt",
            Some(MessageOrigin::SessionCompletion {
                session_id: "s_worker".into(),
                message_id: "m_worker".into(),
            }),
            3_000,
        )
        .await;

        // Record a visible SendUser outbox entry + Head for t-async (matching Bot::append).
        bot_helper
            .storage
            .batch(vec![
                Mutation {
                    key: message_key(&bot_a, 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "su-1".into(),
                            index: 0,
                            text: "Async report ready".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 3_010,
                            turn_id: Some("t-async".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(&bot_a),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 1,
                            discovery_link: None,
                            choice_resolution: None,
                            choice_resolutions: Vec::new(),
                            ..Head::default()
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit outbox message");

        // Verify pre-cancelled token aborts Bot::landmark_labels immediately.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(
            bot_helper
                .landmark_labels(&bot_a, &cancelled)
                .await
                .is_err(),
            "cancelled landmark_labels scan must abort"
        );

        let through = maka_agent_state::session_history::SessionHistory::new(
            root_store.data_writer().expect("history writer"),
            run_owner.clone(),
            bot_a.clone(),
        )
        .capture()
        .await
        .expect("capture history cut")
        .through_sequence;

        // Active Bot A includes both human turn and async SendUser turn with sanitized preview.
        let active_landmarks = query(
            "historyLandmarks",
            json!({ "sessionId": bot_a, "through": through }),
        )
        .await;
        let active_items = active_landmarks["landmarks"]
            .as_array()
            .expect("active landmarks array");
        let active_turns: Vec<&str> = active_items
            .iter()
            .filter_map(|item| item["turnId"].as_str())
            .collect();
        assert_eq!(active_turns, vec!["t-human", "t-async"]);
        assert_eq!(active_items[1]["label"], "Async report ready");

        // 2. Archive Bot A and open replacement Bot B.
        let read_a = query("sessionRead", json!({ "sessionId": bot_a })).await;
        let archived_a = mutate(
            "changeSession",
            json!({
                "sessionId": bot_a,
                "expectedRevision": read_a["session"]["revision"],
                "action": "archive"
            }),
        )
        .await;
        assert_eq!(archived_a["kind"], "changed", "{archived_a}");
        let opened_b = mutate("openBot", json!({ "title": "Bot B" })).await;
        assert_eq!(opened_b["kind"], "opened", "{opened_b}");
        assert_ne!(opened_b["sessionId"].as_str(), Some(bot_a.as_str()));

        // Archived former Bot A still renders in Bot view and keeps its async landmark.
        let archived_landmarks = query(
            "historyLandmarks",
            json!({ "sessionId": bot_a, "through": through }),
        )
        .await;
        let archived_turns: Vec<&str> = archived_landmarks["landmarks"]
            .as_array()
            .expect("archived landmarks array")
            .iter()
            .filter_map(|item| item["turnId"].as_str())
            .collect();
        assert_eq!(archived_turns, vec!["t-human", "t-async"]);

        // 3. Restore former Bot A back into an ordinary conversation.
        let restored_a = mutate(
            "changeSession",
            json!({
                "sessionId": bot_a,
                "expectedRevision": archived_a["session"]["revision"],
                "action": "restore"
            }),
        )
        .await;
        assert_eq!(restored_a["kind"], "changed", "{restored_a}");

        // Restored former Bot A must use human-only landmark sampling (no old async replies).
        let restored_landmarks = query(
            "historyLandmarks",
            json!({ "sessionId": bot_a, "through": through }),
        )
        .await;
        let restored_turns: Vec<&str> = restored_landmarks["landmarks"]
            .as_array()
            .expect("restored landmarks array")
            .iter()
            .filter_map(|item| item["turnId"].as_str())
            .collect();
        assert_eq!(restored_turns, vec!["t-human"]);

        while !host.retire(false, true, false).await.expect("retire host") {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn bot_landmark_cache_hits_at_same_head_folds_deltas_and_resets_on_bot_switch() {
        use maka_event_log::{
            ROOT_MIGRATIONS, RootStore,
            root::{RootNamespaces, RootOwner},
        };
        use std::sync::atomic::Ordering;
        use tokio_util::sync::CancellationToken;

        let dir = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let root_store = Arc::new(
            RootStore::open(root_owner, ROOT_MIGRATIONS)
                .await
                .expect("open root store"),
        );
        let bot = Bot::new(root_store, "s_cache_".into());
        let stop = CancellationToken::new();

        // Register Bot A as active.
        bot.observe(Registration {
            revision: Some(1),
            session: Some("s_cache_a".into()),
        });

        let head_rev = bot
            .storage
            .batch(vec![
                Mutation {
                    key: message_key("s_cache_a", 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "m1".into(),
                            index: 0,
                            text: "First report".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 1_000,
                            turn_id: Some("t-1".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key("s_cache_a"),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 1,
                            discovery_link: None,
                            choice_resolution: None,
                            choice_resolutions: Vec::new(),
                            ..Head::default()
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit message 1")[1]
            .revision;

        // 1. Initial call populates cache (1 scan).
        let first = bot.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(first.get("t-1").map(String::as_str), Some("First report"));
        assert_eq!(bot.landmark_scan_count.load(Ordering::Relaxed), 1);

        // 2. Repeated call at identical Head.through hits cache with 0 additional scans.
        let second = bot.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(second, first);
        assert_eq!(bot.landmark_scan_count.load(Ordering::Relaxed), 1);

        // 3. Append message 2 and advance Head.through to 2; incremental fold preserves t-1 and adds t-2.
        bot.storage
            .batch(vec![
                Mutation {
                    key: message_key("s_cache_a", 2),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 2,
                            message_id: "m2".into(),
                            index: 0,
                            text: "Second report".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 2_000,
                            turn_id: Some("t-2".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key("s_cache_a"),
                    expected_revision: Some(head_rev),
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 2,
                            discovery_link: None,
                            choice_resolution: None,
                            choice_resolutions: Vec::new(),
                            ..Head::default()
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit message 2");

        let third = bot.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(third.get("t-1").map(String::as_str), Some("First report"));
        assert_eq!(third.get("t-2").map(String::as_str), Some("Second report"));
        assert_eq!(bot.landmark_scan_count.load(Ordering::Relaxed), 2);

        // Repeat at Head.through == 2 -> 0 additional scans.
        let fourth = bot.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(fourth, third);
        assert_eq!(bot.landmark_scan_count.load(Ordering::Relaxed), 2);

        // 4. Switching active Bot releases old cache and rebuilds cleanly for Bot B.
        bot.observe(Registration {
            revision: Some(2),
            session: Some("s_cache_b".into()),
        });
        assert!(
            bot.landmark_cache
                .read()
                .expect("bot landmark cache")
                .is_none(),
            "switching Bot must release previous Bot's landmark cache"
        );

        bot.storage
            .batch(vec![
                Mutation {
                    key: message_key("s_cache_b", 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "mb1".into(),
                            index: 0,
                            text: "Bot B report".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 3_000,
                            turn_id: Some("tb-1".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key("s_cache_b"),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 1,
                            discovery_link: None,
                            choice_resolution: None,
                            choice_resolutions: Vec::new(),
                            ..Head::default()
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit bot B message");

        let bot_b_labels = bot.landmark_labels("s_cache_b", &stop).await.unwrap();
        assert_eq!(bot_b_labels.len(), 1);
        assert_eq!(
            bot_b_labels.get("tb-1").map(String::as_str),
            Some("Bot B report")
        );
        assert_eq!(bot.landmark_scan_count.load(Ordering::Relaxed), 3);

        // Bot B repeat hits cache (still 3 total scans).
        let bot_b_cached = bot.landmark_labels("s_cache_b", &stop).await.unwrap();
        assert_eq!(bot_b_cached, bot_b_labels);
        assert_eq!(bot.landmark_scan_count.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn bot_workspace_fixed_to_home_without_project_pollution_or_workspace_change() {
        use maka_agent_state::DriverDomain;
        use maka_capabilities::call::Identity;
        use maka_event_log::{
            ROOT_MIGRATIONS, RootStore,
            root::{RootNamespaces, RootOwner},
        };
        use maka_host_runtime::application::{
            Attachments, NativeActivation, NativeRegistry, NativeServices,
            host::{Configuration as HostConfiguration, Host, LifecycleMode, Options},
        };
        use maka_packages::Package;
        use maka_plugin_core::{
            contract::{Availability, Cardinality, Export, Import},
            operation::{OperationOutcome, OperationResult, Receipt},
            package::{Declaration, EntryDeclaration, Implementation},
        };
        use serde_json::{Value, json};
        use std::collections::BTreeMap;
        use tokio::sync::Mutex;
        use tokio_util::sync::CancellationToken;

        fn test_pkg(id: &str, declaration: Declaration) -> Package {
            let manifest = json!({
                "schemaVersion": 1,
                "id": id,
                "displayName": id,
                "description": "test",
                "application": declaration,
            });
            let files = BTreeMap::from([(
                "maka.extension.json".into(),
                serde_json::to_vec(&manifest).expect("manifest json"),
            )]);
            Package::new(files).expect("test package")
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let fake_home = dir.path().join("fake-home");
        let other_dir = dir.path().join("other-workspace");
        std::fs::create_dir_all(fake_home.join(".maka/agents")).expect("create home agents dir");
        std::fs::create_dir_all(&other_dir).expect("create other dir");
        std::fs::write(
            fake_home.join(".maka/agents/home-reviewer.md"),
            "---\nname: Home Reviewer\ndescription: User-level role\n---\nReview carefully.\n",
        )
        .expect("write home role");
        let expected_home = maka_fs_tools::workspace::project::host_path(
            &std::fs::canonicalize(&fake_home).expect("canonical fake home"),
        )
        .expect("host path for fake home")
        .to_string();

        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let mut migrations = ROOT_MIGRATIONS.to_vec();
        migrations.extend_from_slice(maka_agent_state::MIGRATIONS);
        let root_store = Arc::new(
            RootStore::open(root_owner, &migrations)
                .await
                .expect("open root store"),
        );
        let data = root_store.data_writer().expect("data writer");
        let state = maka_agent_state::Store::new(
            data.clone(),
            DriverDomain::new(data).expect("driver domain"),
        )
        .expect("agent state");

        let (tx, rx) = tokio::sync::oneshot::channel::<NativeServices>();
        let tx = Arc::new(Mutex::new(Some(tx)));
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

        let agent_pkg = test_pkg(
            "test.agent",
            Declaration {
                host: Some(EntryDeclaration {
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
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );
        let gateway_pkg = test_pkg(
            "test.gateway",
            Declaration {
                host: Some(EntryDeclaration {
                    implementation: Implementation::Native {
                        implementation: "test.gateway".into(),
                    },
                    configuration: json!({ "type": "object" }).into(),
                    imports: BTreeMap::from([(
                        "agent".into(),
                        Import {
                            contract: crate::contract(),
                            cardinality: Cardinality::One,
                        },
                    )]),
                    exports: BTreeMap::new(),
                }),
                hosts: BTreeMap::new(),
                ui: None,
                composition: None,
            },
        );

        let deployment = Uuid::new_v4();
        let gateway_key = Uuid::from_u128(1);
        let agent_key = Uuid::from_u128(2);
        let source = root_store
            .commit_application(
                deployment,
                0,
                serde_json::from_value(json!({
                    "instances": {
                        "agent": {
                            "key": agent_key,
                            "package": { "source": "pinned", "package": agent_pkg.application_ref() },
                            "usePackage": "host",
                            "configuration": {
                                "values": {
                                    "bot": true,
                                    "assistant": {
                                        "home": fake_home.to_string_lossy()
                                    },
                                    "permissions": {
                                        "access": "read_only",
                                        "requestPermissions": false
                                    },
                                    "tools": []
                                }
                            }
                        },
                        "gateway": {
                            "key": gateway_key,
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
                    "consumer": [gateway_key],
                    "import": "agent",
                    "grant": {
                        "methods": [
                            "openBot",
                            "observe",
                            "sessionRead",
                            "projects",
                            "roles",
                            "changeSessionWorkspace"
                        ],
                        "recovery": false
                    }
                }
            }))
            .expect("endpoints"),
            product_methods: Default::default(),
        };
        root_store
            .select_committed_application_launch(
                source,
                serde_json::to_value(&configuration).expect("host config json"),
            )
            .await
            .expect("select launch");

        let host = Host::open_with_options(
            root_store.clone(),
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
        let services = rx.await.expect("gateway services");

        let query = |method: &str, payload: Value| {
            let services = services.clone();
            let method = method.to_owned();
            async move {
                let req = services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("request");
                req.call("agent", 0, method, payload, Attachments::new())
                    .expect("query")
                    .await
                    .expect("reply")
            }
        };
        let mutate = |method: &str, payload: Value| {
            let services = services.clone();
            let method = method.to_owned();
            async move {
                let req = services
                    .request(
                        Identity::Remote {
                            request_id: Uuid::new_v4(),
                        },
                        CancellationToken::new(),
                    )
                    .expect("request");
                let reply = req
                    .mutate(
                        "agent",
                        0,
                        method,
                        payload,
                        Uuid::new_v4(),
                        json!({}),
                        Attachments::new(),
                    )
                    .expect("mutate")
                    .await
                    .expect("mutate reply");
                match reply.receipt {
                    Receipt::Recorded {
                        outcome:
                            OperationOutcome::Returned {
                                result: OperationResult::Success { value },
                            },
                        ..
                    } => value,
                    other => panic!("unexpected mutation receipt: {other:?}"),
                }
            }
        };

        // 1. openBot accepts legacy workspace field for wire compat, but pins Bot to $HOME.
        let opened = mutate(
            "openBot",
            json!({
                "title": "Bot Home",
                "workspace": { "kind": "directory", "path": other_dir.to_string_lossy() }
            }),
        )
        .await;
        assert_eq!(opened["kind"], "opened", "{opened}");
        let bot_id = opened["sessionId"].as_str().expect("bot id").to_owned();

        let session = query("sessionRead", json!({ "sessionId": bot_id })).await;
        assert_eq!(
            session["session"]["workspacePath"].as_str(),
            Some(expected_home.as_str()),
            "Bot workspace must be pinned to home directory: {session}"
        );
        let observed = query("observe", json!({ "sessionId": bot_id })).await;
        assert!(
            observed["session"]["workspace"]["projectId"].is_null(),
            "Bot workspace must not attach a projectId: {observed}"
        );

        // 2. Opening Bot must not register $HOME into the persisted projects table.
        let projects = query("projects", json!({ "kind": "list", "cursor": null })).await;
        assert_eq!(
            projects["projects"].as_array().map(Vec::len),
            Some(0),
            "Bot creation must not pollute projects table with $HOME: {projects}"
        );

        // 3. Roles for Bot ($HOME) must not duplicate user roles as project scope.
        let roles = query("roles", json!({ "sessionId": bot_id })).await;
        let role_list = roles["roles"].as_array().expect("roles array");
        assert_eq!(role_list.len(), 1, "home role must appear once: {roles}");
        assert_eq!(role_list[0]["slug"], "home-reviewer");
        assert_eq!(role_list[0]["scope"], "user");
        let writable = roles["writableLocations"]
            .as_array()
            .expect("writable locations");
        assert!(
            !writable.iter().any(|loc| loc == "project:maka"),
            "home workspace must not advertise project:maka as writable: {roles}"
        );
        assert!(
            writable.iter().any(|loc| loc == "user:maka"),
            "home workspace must advertise user:maka as writable: {roles}"
        );

        // 4. changeSessionWorkspace rejects Bot sessions and leaves workspace untouched.
        let changed = mutate(
            "changeSessionWorkspace",
            json!({
                "sessionId": bot_id,
                "expectedRevision": session["session"]["revision"],
                "path": other_dir.to_string_lossy()
            }),
        )
        .await;
        assert_eq!(changed["kind"], "rejected", "{changed}");
        assert_eq!(changed["reason"], "session_unavailable", "{changed}");
        let after = query("sessionRead", json!({ "sessionId": bot_id })).await;
        assert_eq!(
            after["session"]["workspacePath"].as_str(),
            Some(expected_home.as_str()),
        );

        while !host.retire(false, true, false).await.expect("retire host") {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[test]
    fn bot_prompt_states_action_queue_and_choice_status_principles() {
        let prompt = bot_prompt(
            Language::default(),
            &[SEND_USER.into(), CHOICE_STATUS.into(), SLEEP.into()],
            None,
        );
        assert!(prompt.contains("1-8 options"), "{prompt}");
        assert!(prompt.contains("ChoiceStatus"), "{prompt}");
        assert!(prompt.contains("update"), "{prompt}");
        assert!(prompt.contains("dismiss"), "{prompt}");
        assert!(prompt.contains("pinned action queue"), "{prompt}");
    }

    #[tokio::test]
    async fn open_choices_backfills_legacy_outbox_once_and_reads_o1() {
        use maka_event_log::{
            ROOT_MIGRATIONS, RootStore,
            root::{RootNamespaces, RootOwner},
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let root_store = Arc::new(
            RootStore::open(root_owner, ROOT_MIGRATIONS)
                .await
                .expect("open root store"),
        );
        let bot = Bot::new(root_store, "test/".into());
        let session = "s_legacy_open_choices";

        let open_prompt = BotChoicePrompt {
            id: "dns_cutover".into(),
            prompt: "Point A record to new IP".into(),
            mode: BotChoiceMode::Single,
            options: vec![BotChoiceOption {
                id: "done".into(),
                label: "Completed".into(),
                description: None,
            }],
            allow_other: false,
            resolution: None,
            dismissed: None,
            updated_at: None,
            revision: 0,
        };
        let resolved_prompt = BotChoicePrompt {
            id: "old_resolved".into(),
            prompt: "Already decided".into(),
            mode: BotChoiceMode::Single,
            options: vec![BotChoiceOption {
                id: "yes".into(),
                label: "Yes".into(),
                description: None,
            }],
            allow_other: false,
            resolution: Some(BotChoiceResolution {
                selected_option_ids: vec!["yes".into()],
                selected_labels: vec!["Yes".into()],
                note: None,
                resolved_at: 2_000,
                message_id: Some("u-1".into()),
                turn_id: Some("t-u1".into()),
            }),
            dismissed: None,
            updated_at: None,
            revision: 0,
        };
        let dismissed_prompt = BotChoicePrompt {
            id: "old_dismissed".into(),
            prompt: "Already closed".into(),
            mode: BotChoiceMode::Single,
            options: vec![BotChoiceOption {
                id: "ok".into(),
                label: "OK".into(),
                description: None,
            }],
            allow_other: false,
            resolution: None,
            dismissed: Some(BotChoiceDismissal {
                at: 3_000,
                by: BotChoiceDismissActor::Bot,
                reason: Some("No longer needed".into()),
            }),
            updated_at: None,
            revision: 0,
        };

        bot.storage
            .batch(vec![
                Mutation {
                    key: message_key(session, 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "m-1".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(open_prompt.clone()),
                            at: 1_000,
                            turn_id: Some("t-1".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: message_key(session, 2),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 2,
                            message_id: "m-2".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(resolved_prompt),
                            at: 2_000,
                            turn_id: Some("t-2".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: message_key(session, 3),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 3,
                            message_id: "m-3".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(dismissed_prompt),
                            at: 3_000,
                            turn_id: Some("t-3".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(session),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 3,
                            ..Head::default()
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("seed legacy outbox");

        assert!(
            bot.storage
                .read(open_choices_key(session))
                .await
                .unwrap()
                .is_none(),
            "legacy database starts without open_choices index"
        );

        let first = bot
            .open_choices(session)
            .await
            .expect("backfill open_choices");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].sequence, 1);
        assert_eq!(first[0].choices, open_prompt);

        let persisted = bot
            .read::<OpenChoicesIndex>(&open_choices_key(session))
            .await
            .expect("read persisted index")
            .1
            .expect("index must be persisted after first read");
        assert_eq!(persisted.items, first);

        let second = bot.open_choices(session).await.expect("second o1 read");
        assert_eq!(second, first);
    }

    #[test]
    fn choice_status_tool_schema_is_flat_object_without_top_level_combinators() {
        let schema = serde_json::to_value(schemars::schema_for!(ChoiceStatusInput))
            .expect("ChoiceStatus schema");
        assert_eq!(
            schema.get("type").and_then(Value::as_str),
            Some("object"),
            "ChoiceStatus schema must have root type=object: {schema}"
        );
        for forbidden in ["oneOf", "anyOf", "allOf"] {
            assert!(
                schema.get(forbidden).is_none(),
                "ChoiceStatus schema must not contain top-level {forbidden}: {schema}"
            );
        }
        let props = schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties object");
        for field in [
            "action",
            "id",
            "prompt",
            "mode",
            "options",
            "allowOther",
            "reason",
        ] {
            assert!(
                props.contains_key(field),
                "missing property {field}: {schema}"
            );
        }
    }

    #[tokio::test]
    async fn landmark_cache_invalidates_when_choice_updates_in_place() {
        use maka_event_log::{
            ROOT_MIGRATIONS, RootStore,
            root::{RootNamespaces, RootOwner},
        };
        use tokio_util::sync::CancellationToken;

        let dir = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let root_store = Arc::new(
            RootStore::open(root_owner, ROOT_MIGRATIONS)
                .await
                .expect("open root store"),
        );
        let bot = Bot::new(root_store, "lm_choice_".into());
        let session = "s_lm_choice";
        bot.observe(Registration {
            revision: Some(1),
            session: Some(session.into()),
        });
        let prompt_v0 = BotChoicePrompt {
            id: "gate".into(),
            prompt: "Original gate prompt".into(),
            mode: BotChoiceMode::Single,
            options: vec![BotChoiceOption {
                id: "ok".into(),
                label: "OK".into(),
                description: None,
            }],
            allow_other: false,
            resolution: None,
            dismissed: None,
            updated_at: None,
            revision: 0,
        };
        bot.storage
            .batch(vec![
                Mutation {
                    key: message_key(session, 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "m1".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(prompt_v0.clone()),
                            at: 100,
                            turn_id: Some("t-gate".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(session),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 1,
                            ..Head::default()
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("seed v0");

        let stop = CancellationToken::new();
        let labels_v0 = bot.landmark_labels(session, &stop).await.unwrap();
        assert_eq!(
            labels_v0.get("t-gate").map(String::as_str),
            Some("Original gate prompt")
        );
        let scans_after_v0 = bot
            .landmark_scan_count
            .load(std::sync::atomic::Ordering::Relaxed);

        // In-place prompt edit refreshes the affected turn via point lookup with 0 full rescans.
        let mut prompt_v1 = prompt_v0;
        prompt_v1.prompt = "Updated gate prompt".into();
        prompt_v1.revision = 1;
        let (msg_rev, _) = bot
            .read::<BotMessage>(&message_key(session, 1))
            .await
            .unwrap();
        let (head_rev, head_opt) = bot.read::<Head>(&head_key(session)).await.unwrap();
        let mut head = head_opt.unwrap();
        head.push_choice_update(1, Some("t-gate".into()), prompt_v1.clone());
        bot.storage
            .batch(vec![
                Mutation {
                    key: message_key(session, 1),
                    expected_revision: msg_rev,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "m1".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(prompt_v1.clone()),
                            at: 100,
                            turn_id: Some("t-gate".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(session),
                    expected_revision: head_rev,
                    data: Data::Present(serde_json::to_value(&head).unwrap()),
                },
            ])
            .await
            .expect("update in place");

        let labels_v1 = bot.landmark_labels(session, &stop).await.unwrap();
        assert_eq!(
            labels_v1.get("t-gate").map(String::as_str),
            Some("Updated gate prompt")
        );
        assert_eq!(
            bot.landmark_scan_count
                .load(std::sync::atomic::Ordering::Relaxed),
            scans_after_v0,
            "in-place prompt edit must not trigger a full history rescan"
        );

        // Terminal dismiss/resolve updates do not change the prompt and must perform 0 scans.
        let mut prompt_v2 = prompt_v1;
        prompt_v2.dismissed = Some(BotChoiceDismissal {
            at: 200,
            by: BotChoiceDismissActor::User,
            reason: None,
        });
        let (msg_rev2, _) = bot
            .read::<BotMessage>(&message_key(session, 1))
            .await
            .unwrap();
        let (head_rev2, head_opt2) = bot.read::<Head>(&head_key(session)).await.unwrap();
        let mut head2 = head_opt2.unwrap();
        head2.push_choice_update(1, Some("t-gate".into()), prompt_v2.clone());
        bot.storage
            .batch(vec![
                Mutation {
                    key: message_key(session, 1),
                    expected_revision: msg_rev2,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "m1".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(prompt_v2),
                            at: 100,
                            turn_id: Some("t-gate".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(session),
                    expected_revision: head_rev2,
                    data: Data::Present(serde_json::to_value(&head2).unwrap()),
                },
            ])
            .await
            .expect("dismiss choice");

        let labels_v2 = bot.landmark_labels(session, &stop).await.unwrap();
        assert_eq!(
            labels_v2.get("t-gate").map(String::as_str),
            Some("Updated gate prompt")
        );
        assert_eq!(
            bot.landmark_scan_count
                .load(std::sync::atomic::Ordering::Relaxed),
            scans_after_v0,
            "terminal dismiss/resolve update must not rescan outbox history"
        );
    }

    #[tokio::test]
    async fn same_batch_auto_choice_id_avoids_explicit_id_and_duplicate_legacy_ids_fail_ambiguously()
     {
        use maka_event_log::{
            ROOT_MIGRATIONS, RootStore,
            root::{RootNamespaces, RootOwner},
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let root_owner = Arc::new(
            RootOwner::create(
                &dir.path().join("root"),
                &RootNamespaces {
                    ownership: dir.path().join("ownership"),
                    control: dir.path().join("control"),
                },
            )
            .expect("create root"),
        );
        let root_store = Arc::new(
            RootStore::open(root_owner, ROOT_MIGRATIONS)
                .await
                .expect("open root store"),
        );
        let writer = root_store.data_writer().expect("data writer");
        let artifacts = maka_agent_state::artifacts::ArtifactStore::new(writer.clone());
        let bot = Arc::new(Bot::new(root_store.clone(), "batch_id_".into()));
        let session = "s_batch_id";

        let opt = vec![BotChoiceOption {
            id: "ok".into(),
            label: "OK".into(),
            description: None,
        }];
        let messages = vec![
            RecordedBotMessage {
                text: String::new(),
                attachments: Vec::new(),
                choices: Some(choices::NormalizedChoiceInput {
                    id: None,
                    prompt: "First auto card".into(),
                    mode: BotChoiceMode::Single,
                    options: opt.clone(),
                    allow_other: false,
                }),
            },
            RecordedBotMessage {
                text: String::new(),
                attachments: Vec::new(),
                choices: Some(choices::NormalizedChoiceInput {
                    id: Some("D1".into()),
                    prompt: "Second explicit D1 card".into(),
                    mode: BotChoiceMode::Single,
                    options: opt.clone(),
                    allow_other: false,
                }),
            },
        ];
        bot.append(
            writer.clone(),
            artifacts.clone(),
            Vec::new(),
            session,
            "t1",
            false,
            "msg-batch-1",
            "fp-batch-1",
            messages,
            100,
            None,
        )
        .await
        .expect("append same-batch choices");

        let open = bot.open_choices(session).await.expect("open choices");
        assert_eq!(open.len(), 2);
        assert_eq!(open[0].sequence, 1);
        assert_eq!(open[0].choices.id, "D1_1");
        assert_eq!(open[1].sequence, 2);
        assert_eq!(open[1].choices.id, "D1");

        // Legacy DB with two open cards sharing the same explicit id:
        // both remain visible in open_choices, while by-id update/dismiss reject unambiguously.
        let legacy_session = "s_legacy_dup";
        let dup_prompt = |title: &str| BotChoicePrompt {
            id: "dup_gate".into(),
            prompt: title.into(),
            mode: BotChoiceMode::Single,
            options: opt.clone(),
            allow_other: false,
            resolution: None,
            dismissed: None,
            updated_at: None,
            revision: 0,
        };
        bot.storage
            .batch(vec![
                Mutation {
                    key: message_key(legacy_session, 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 1,
                            message_id: "m1".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(dup_prompt("First dup")),
                            at: 100,
                            turn_id: Some("t1".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: message_key(legacy_session, 2),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BotMessage {
                            discovery: None,
                            sequence: 2,
                            message_id: "m2".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(dup_prompt("Second dup")),
                            at: 101,
                            turn_id: Some("t2".into()),
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(legacy_session),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 2,
                            ..Head::default()
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("seed legacy duplicate ids");

        let backfilled = bot
            .open_choices(legacy_session)
            .await
            .expect("backfill open choices");
        assert_eq!(backfilled.len(), 2);

        let update_err = bot
            .update_open_choice_by_id(
                writer.clone(),
                legacy_session,
                "dup_gate",
                choices::ChoicePatch {
                    prompt: Some("Attempt update".into()),
                    mode: None,
                    options: None,
                    allow_other: None,
                },
                200,
            )
            .await
            .expect_err("ambiguous update must fail");
        assert!(
            update_err
                .to_string()
                .contains("Multiple open choice cards"),
            "{update_err:?}"
        );

        let dismiss_err = bot
            .dismiss_open_choice_by_id(
                writer.clone(),
                legacy_session,
                "dup_gate",
                Some("cleanup".into()),
                200,
            )
            .await
            .expect_err("ambiguous dismiss must fail");
        assert!(
            dismiss_err
                .to_string()
                .contains("Multiple open choice cards"),
            "{dismiss_err:?}"
        );
    }
}
