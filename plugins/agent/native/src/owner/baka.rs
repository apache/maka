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

//! Baka mode keeps one persistent Session per installation. Baka replies and
//! authorized worker results share a Host-owned outbox separate from Run state,
//! so a crash neither loses nor repeats a recorded message.
//!
//! The registered Baka record is the only source of Baka identity. Tool grants,
//! recovery and `SendUser` all consult it, so forks and Sessions derived from the
//! Baka are ordinary Sessions.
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
pub(super) const GROUP_WORK: &str = "GroupWork";
pub(super) const DISMISS_CHOICE: &str = "DismissChoice";
/// Ends the Turn and waits for events; it has no duration.
pub(super) const SLEEP: &str = "sleep";
pub(super) const GET_RUNTIME_SNAPSHOT: &str = super::runtime_snapshot::NAME;
const SLEEP_RECEIPT: &str = "Turn ended. You will be woken by a user message, a background task result or a scheduled event.";
pub(super) const SHOW_ON_DESKTOP: &str = "ShowOnDesktop";
pub(super) const HIDE_FROM_DESKTOP: &str = "HideFromDesktop";
pub(super) const MOVE_ON_DESKTOP: &str = "MoveOnDesktop";
pub(super) const TOOLS: [&str; 8] = [
    SHOW_ON_DESKTOP,
    MOVE_ON_DESKTOP,
    HIDE_FROM_DESKTOP,
    SEND_USER,
    DISMISS_CHOICE,
    GROUP_WORK,
    SLEEP,
    GET_RUNTIME_SNAPSHOT,
];
pub(super) const COORDINATION_TOOLS: &[&str] = &[
    "ScheduledTask",
    "DiscoveryMemory",
    "CreateGoal",
    "GetGoal",
    "GoalStatus",
    "Recall",
    "RecallMaterial",
    "RecallMore",
    "ManageMemory",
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
    "RoomSpaceObserve",
    "RoomSpaceAct",
    "SessionManage",
    "Read",
    super::video_view::NAME,
    settings_tools::GET,
    settings_tools::UPDATE,
    super::quick_tools_tools::GET,
    super::quick_tools_tools::UPDATE,
];
const PAGE: usize = 100;
const RECORD_KEY: &str = "baka";
const COMMITMENT_NUDGE_PREFIX: &str = "Commitment check:";

struct BakaTurnCommitmentSnapshot {
    user_message: String,
    sandbox_floor: maka_sandbox::Sandbox,
    async_dispatched: bool,
    scheduled_task_changed: bool,
    scheduled_trigger: bool,
}

fn has_periodic_schedule_cue(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    for (index, word) in words.iter().enumerate() {
        if matches!(
            *word,
            "daily" | "hourly" | "weekly" | "monthly" | "recurring" | "periodic" | "cron"
        ) {
            return true;
        }
        if *word == "every"
            && words[index + 1..].iter().take(3).any(|word| {
                matches!(
                    *word,
                    "second"
                        | "seconds"
                        | "minute"
                        | "minutes"
                        | "hour"
                        | "hours"
                        | "day"
                        | "days"
                        | "weekday"
                        | "weekdays"
                        | "weekend"
                        | "weekends"
                        | "week"
                        | "weeks"
                        | "month"
                        | "months"
                        | "sunday"
                        | "monday"
                        | "tuesday"
                        | "wednesday"
                        | "thursday"
                        | "friday"
                        | "saturday"
                        | "morning"
                        | "evening"
                        | "night"
                )
            })
        {
            return true;
        }
    }
    let chars: Vec<char> = text.chars().collect();
    for (index, &char) in chars.iter().enumerate() {
        if char != '每' {
            continue;
        }
        if chars.get(index + 1) == Some(&'隔') {
            return true;
        }
        let mut cursor = index + 1;
        let mut allowed = 0;
        while cursor < chars.len() && allowed < 6 {
            if chars[cursor].is_whitespace() {
                cursor += 1;
                continue;
            }
            let rest: String = chars[cursor..(cursor + 2).min(chars.len())]
                .iter()
                .collect();
            if ["小时", "分钟", "秒钟", "星期"]
                .iter()
                .any(|unit| rest == *unit)
                || matches!(
                    chars[cursor],
                    '秒' | '天' | '日' | '晚' | '周' | '月' | '年'
                )
            {
                return true;
            }
            if chars[cursor].is_ascii_digit()
                || matches!(
                    chars[cursor],
                    '一' | '二'
                        | '两'
                        | '三'
                        | '四'
                        | '五'
                        | '六'
                        | '七'
                        | '八'
                        | '九'
                        | '十'
                        | '百'
                        | '千'
                        | '万'
                        | '半'
                        | '个'
                )
            {
                cursor += 1;
                allowed += 1;
                continue;
            }
            break;
        }
    }
    false
}

fn is_async_dispatch_call(name: &str, input: Option<&Value>) -> bool {
    match name {
        "SessionCreate" | "SessionSend" | "SessionRespond" | "RoomSpaceAct" | "CreateGoal" => true,
        "ScheduledTask" => input
            .and_then(|v| v.get("request"))
            .and_then(|r| r.get("mode"))
            .and_then(Value::as_str)
            .is_some_and(|mode| matches!(mode, "create" | "update" | "resume")),
        _ => false,
    }
}

fn is_business_rejected_dispatch(tool_name: &str, value: &Value) -> bool {
    match tool_name {
        "SessionSend" => value.get("kind").and_then(Value::as_str) == Some("rejected"),
        "RoomSpaceAct" => value.get("ok").and_then(Value::as_bool) == Some(false),
        _ => false,
    }
}

fn truncate_tail_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let tail: String = text.chars().skip(total - max_chars).collect();
    format!("…{tail}")
}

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
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Head {
    through: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    discovery_link: Option<BakaDiscoveryLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    choice_resolution: Option<BakaChoiceResolutionUpdate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    choice_resolutions: Vec<BakaChoiceResolutionUpdate>,
}

impl Head {
    pub(super) fn push_choice_resolution(
        &mut self,
        sequence: u64,
        turn_id: Option<String>,
        choice_id: String,
        resolution: BakaChoiceResolution,
    ) -> u64 {
        let next_revision = self
            .choice_resolution
            .as_ref()
            .map_or(1, |prev| prev.revision + 1);
        let update = BakaChoiceResolutionUpdate {
            revision: next_revision,
            sequence,
            turn_id,
            choice_id,
            resolution,
        };
        if self.choice_resolutions.is_empty()
            && let Some(prev) = self.choice_resolution.clone()
        {
            self.choice_resolutions.push(prev);
        }
        self.choice_resolution = Some(update.clone());
        self.choice_resolutions.push(update);
        if self.choice_resolutions.len() > choices::BAKA_CHOICE_RESOLUTION_HISTORY_LIMIT {
            let overflow =
                self.choice_resolutions.len() - choices::BAKA_CHOICE_RESOLUTION_HISTORY_LIMIT;
            self.choice_resolutions.drain(..overflow);
        }
        next_revision
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct OpenChoicesIndex {
    #[serde(default)]
    pub items: Vec<BakaOpenChoice>,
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
}

pub(super) fn is_proactive_message_origin(
    origin: Option<&maka_agent_facts::message::MessageOrigin>,
) -> bool {
    use maka_agent_facts::message::MessageOrigin;
    matches!(
        origin,
        Some(
            MessageOrigin::BakaWorker { .. }
                | MessageOrigin::SessionCompletion { .. }
                | MessageOrigin::Automation { .. }
                | MessageOrigin::Goal { .. }
                | MessageOrigin::DiscoveryReport { .. }
        )
    )
}

enum Appended {
    Recorded(Call),
    Duplicate(Call),
}

struct AppendBakaOutbox {
    delivery: Option<delivery::Publication>,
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
    messages: Vec<RecordedBakaMessage>,
    at: i64,
    discovery: Option<DiscoveryPublication>,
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

impl AppendBakaOutbox {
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

impl maka_event_log::writeback::Statement for AppendBakaOutbox {
    type Value = (Appended, Option<tokio::sync::watch::Sender<()>>);
    type Output = Appended;

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = Vec::new();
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
                    value: (Appended::Duplicate(call), None),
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
        let call = Call {
            message_id: self.message_id.clone(),
            fingerprint: self.fingerprint.clone(),
            first: through + 1,
            count: self.messages.len() as u64,
            proactive: self.proactive,
        };
        head.through += call.count;

        let has_choices = self.messages.iter().any(|m| m.choices.is_some());
        let mut open_state = if has_choices || through == 0 {
            Some(read_open_choices_in_tx(
                &self.storage,
                db,
                &self.writer,
                &self.session,
                through,
            )?)
        } else {
            None
        };
        let mut open_ids: std::collections::HashSet<String> = open_state
            .as_ref()
            .map(|(_, idx)| idx.items.iter().map(|e| e.choices.id.clone()).collect())
            .unwrap_or_default();

        let mut mutations = vec![
            Mutation {
                key: head_key(&self.session),
                expected_revision: revision,
                data: Data::Present(serde_json::to_value(&head)?),
            },
            Mutation {
                key: call_key(&self.session, &self.message_id),
                expected_revision: None,
                data: Data::Present(serde_json::to_value(&call)?),
            },
        ];
        if let Some(publication) = &self.delivery {
            self.check_delivery(db, publication)?;
            if publication.remote {
                mutations.push(Mutation {
                    key: delivery::remote_receipt(&self.session, &publication.source.dispatch_id),
                    expected_revision: None,
                    data: Data::Present(serde_json::to_value(publication.source.run_id)?),
                });
            }
            // Independent of model context consumption. A read cursor can seek
            // directly to the next worker even when the UI only loaded the tail.
            mutations.push(Mutation {
                key: format!("outbox/{}/worker/{:020}", self.session, call.first),
                expected_revision: None,
                data: Data::Present(serde_json::json!(call.first)),
            });
            mutations.push(Mutation {
                key: format!("{}{}/{:020}", delivery::PENDING, self.session, call.first),
                expected_revision: None,
                data: Data::Present(serde_json::json!(call.first)),
            });
        }
        for (index, item) in self.messages.iter().enumerate() {
            if let Some(handoff) = &item.handoff {
                self.check_handoff(db, handoff)?;
            }
            let sequence = call.first + index as u64;
            let prompt = item.choices.clone().map(|c| c.into_prompt(sequence));
            if let (Some(open_prompt), Some((_, open_index))) =
                (prompt.as_ref(), open_state.as_mut())
            {
                if !open_ids.insert(open_prompt.id.clone()) {
                    return Err(RootError::InvalidTransition(format!(
                        "An open choice card with id '{}' already exists; dismiss it first or choose another id.",
                        open_prompt.id
                    )));
                }
                open_index.items.push(BakaOpenChoice {
                    sequence,
                    turn_id: Some(self.turn.clone()),
                    at: self.at,
                    choices: open_prompt.clone(),
                });
            }
            mutations.push(Mutation {
                key: message_key(&self.session, sequence),
                expected_revision: None,
                data: Data::Present(serde_json::to_value(&BakaMessage {
                    worker_result: self.delivery.as_ref().map(|d| d.source.clone()),
                    discovery: self.discovery.clone(),
                    sequence,
                    message_id: self.message_id.clone(),
                    index: index as u32,
                    text: item.text.clone(),
                    attachments: item.attachments.clone(),
                    choices: prompt,
                    handoff: item.handoff.clone(),
                    at: self.at,
                    turn_id: Some(self.turn.clone()),
                    reply_to_message_id: item.reply_to_message_id.clone(),
                })?),
            });
        }
        if let Some((open_rev, open_index)) = open_state {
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
            value: (Appended::Recorded(call), Some(self.changed.clone())),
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

/// Written with the claim of every Baka Session, so a replaced Baka is still known as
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
pub(in crate::owner) fn open_choices_key(session: &str) -> String {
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
    // Cold backfill runs asynchronously via `Baka::open_choices` outside SQLite
    // write locks; never synchronously scan `1..=through` inside a write transaction.
    Err(maka_event_log::StoreError::InvalidTransition(
        "baka_open_choices_index_uninitialized".into(),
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
pub(super) use choices::is_baka_choice_expired;
pub(super) mod delivery;
mod publication;
mod wake;
mod work;
pub(in crate::owner) use work::WorkWrite;

pub(in crate::owner) use choices::{
    BakaChoiceImSelection, combine_baka_message_text_and_choices,
    format_baka_choice_im_already_resolved, format_baka_choice_im_invalid,
    format_baka_choice_im_submit_failed, format_open_choices, parse_baka_choice_im_command,
    parse_baka_choice_im_selection,
};

#[derive(Clone)]
struct LandmarkLabelCache {
    session_id: String,
    through: u64,
    labels: HashMap<String, String>,
}

pub(super) struct Baka {
    pub(super) storage: Arc<maka_host_runtime::storage::Storage>,
    owner: OnceLock<Weak<Owner>>,
    current: RwLock<Registration>,
    /// Disposable in-memory derived `turn_id -> <=96B label` cache for the active Baka.
    /// Never held across storage I/O; cleared when Baka identity changes.
    landmark_cache: RwLock<Option<LandmarkLabelCache>>,
    #[cfg(test)]
    landmark_scan_count: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    commitment_history_scans: std::sync::atomic::AtomicUsize,
    creation: Arc<Mutex<()>>,
    moves: tokio::sync::watch::Sender<(u64, DesktopMove)>,
    desktop: tokio::sync::watch::Sender<DesktopOverlayState>,
    changed: tokio::sync::watch::Sender<()>,
    pub(super) realtime: std::sync::Mutex<Option<realtime::stream::Link>>,
    pub(super) live_digest: std::sync::Mutex<realtime::Digests>,
    pub(super) call_revision: std::sync::atomic::AtomicU64,
    choice_locks: choices::BakaChoiceLocks,
}
impl Baka {
    pub fn new(store: Arc<RootStore>, prefix: String) -> Self {
        Self {
            storage: Arc::new(maka_host_runtime::storage::Storage::new(
                store,
                prefix,
                Namespace::new("maka.baka", maka_plugin_core::scope::Scope::Profile)
                    .expect("baka namespace"),
            )),
            owner: OnceLock::new(),
            current: RwLock::new(Registration::default()),
            landmark_cache: RwLock::new(None),
            #[cfg(test)]
            landmark_scan_count: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            commitment_history_scans: std::sync::atomic::AtomicUsize::new(0),
            creation: Arc::new(Mutex::new(())),
            moves: tokio::sync::watch::channel((
                0,
                DesktopMove::Named {
                    position: DesktopPosition::Auto,
                },
            ))
            .0,
            desktop: tokio::sync::watch::channel(DesktopOverlayState::Hidden).0,
            changed: tokio::sync::watch::channel(()).0,
            realtime: Default::default(),
            live_digest: Default::default(),
            call_revision: Default::default(),
            choice_locks: choices::BakaChoiceLocks::default(),
        }
    }
    /// Read the registered Baka before any queued work is scheduled.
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
            .expect("baka bound once");
    }
    pub async fn finish(&self) -> Result<(), String> {
        self.storage.finish().await
    }
    /// The single decision of whether a Session is the Baka.
    pub(super) fn is(&self, session: &str) -> bool {
        self.current
            .read()
            .expect("baka identity")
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
        let mut current = self.current.write().expect("baka identity");
        if registration.revision <= current.revision {
            return;
        }
        let changed = current.session != registration.session;
        if changed {
            self.desktop.send_replace(DesktopOverlayState::Hidden);
        }
        *current = registration;
        drop(current);
        if changed {
            *self.landmark_cache.write().expect("baka landmark cache") = None;
            self.changed.send_replace(());
        }
    }
    pub(super) fn sessions_changed(&self, session: &str, retired: Option<&[String]>) {
        let current = self.current.read().expect("baka identity");
        let baka = current.session.as_deref() == Some(session);
        if let Some(additional) = retired {
            self.desktop.send_if_modified(|state| {
                let DesktopOverlayState::Shown { target, .. } = state else {
                    return false;
                };
                if !baka
                    && !matches!(target, DesktopTarget::Session { session_id }
                    if session_id == session || additional.contains(session_id))
                {
                    return false;
                }
                *state = DesktopOverlayState::Hidden;
                true
            });
        }
        if baka {
            self.changed.send_replace(());
        }
    }
    pub(super) fn session(&self) -> Option<String> {
        self.current.read().expect("baka identity").session.clone()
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
    ) -> Result<Option<BakaMessage>, String> {
        self.read::<BakaMessage>(&message_key(session, sequence))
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
        let desktop = |name: &str, description: &str, schema| ToolRegistration {
            definition: ToolDefinition {
                provider: None,
                name: name.into(),
                description: description.into(),
                input_schema: serde_json::to_value(schema).expect("desktop tool schema"),
                output_schema: None,
                freeform: None,
            },
            nesting: ToolNesting::Nestable,
            semantics: ToolSemantics::ExclusiveStep,
            handler: ToolHandler::Prepared(self.clone()),
        };
        vec![
            desktop(SHOW_ON_DESKTOP, "Point the desktop capsule at an existing SendUser message, a stage (the spec block in that message), or a local Agent session. Use the SendUser messageId and zero-based index. Prefer glance. Expand only when the user needs the panel now. Never expose private content unprompted.", schemars::schema_for!(ShowOnDesktop)),
            desktop(MOVE_ON_DESKTOP, r#"Move the desktop capsule without opening or changing its panel. For "come here", "move to my cursor" or "你到这来", use position "cursor". For a corner or edge use its named position. For an exact point supply only x and y from 0 to 1 across the active display's visible area, measured from the top left. Use position "auto" to get out of the way and resume automatic placement."#, schemars::schema_for!(MoveOnDesktop)),
            desktop(HIDE_FROM_DESKTOP, "Hide the desktop capsule and its panel without changing the conversation.", schemars::schema_for!(DesktopOverlayRead)),
            ToolRegistration {
                definition: ToolDefinition {
                    provider: None,
                    name: SEND_USER.into(),
                    description: "Send messages to your user at any point in a Turn (to reply right away, share progress, or deliver results). The user sees only messages you send with SendUser or the final reply passed to sleep; ordinary replies stay internal. Each message may include markdown text, optional attachments (attachment:<id> or maka://session/<worker>/attachments/<id> for images, audio, video, or files), an optional non-blocking inline choice card (choices: 1..8 single/multi options; multiple cards may coexist across messages with unique open ids), a handoff card (handoff.sessionId opens a direct Agent conversation), optional replyToMessageId (set to the exact `[userMessageId: <id>]` from the user message when explicitly replying to an earlier, delayed, or non-adjacent user question; omit for ordinary adjacent 1-to-1 Q&A), or any combination. Surface genuine user decisions or manual actions as choices (use a 1-option card for manual confirmations), never pure FYI updates or completed work; cards are immutable and stay pinned, so do not nag in chat unless urgency or facts materially change. Send only when something is worth the user's attention, and send nothing otherwise. Reuse the same messageId when retrying the same content.".into(),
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
                    name: GROUP_WORK.into(),
                    description: "Use GroupWork as soon as two or more workers share one goal, whether they work in parallel or in sequence. Keep conversation and task titles short and natural, using a concise phrase of a few words in the user's language. Keep details in the conversation, choice card or preview. When blocked or awaiting a decision, name the action directly, such as \"Confirm deployment plan\". Supply the full memberSessionIds list (use maka://root/{rootId}/session/{sessionId} for remote members). Reuse the returned id to update the task. Each call replaces membership and choice links, so include all current members and all relevant open SendUser choiceIds. Open choices already flag the task for the user. Set blocked only for a separate blocker requiring user action and clear it when resolved. An empty member list proposes work.".into(),
                    input_schema: serde_json::to_value(schemars::schema_for!(WorkGroup)).expect("GroupWork schema"),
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
                    name: DISMISS_CHOICE.into(),
                    description: "Silently close an open user action card without sending a chat message when it is obsolete, superseded, or already handled. If options or facts changed, dismiss the old card first and send a fresh card via SendUser.".into(),
                    input_schema: serde_json::to_value(schemars::schema_for!(
                        choices::DismissChoiceInput
                    ))
                    .expect("DismissChoice schema"),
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
                    description: "End this Turn and wait. You are woken by a user message, a finished background task or a scheduled event; there is no duration to choose, and nothing runs until one of them arrives. Call it on its own as your last action once nothing is left to do now: either after any SendUser, or with `reply` to publish your final messages and end the Turn in this step. It is refused while a message is about to reach you in this Turn; handle that message first.".into(),
                    input_schema: serde_json::to_value(schemars::schema_for!(SleepInput))
                        .expect("sleep schema"),
                    output_schema: None,
                    freeform: None,
                },
                nesting: ToolNesting::DirectOnly,
                semantics: ToolSemantics::FinishTurn,
                handler: ToolHandler::Prepared(self.clone()),
            },
            ToolRegistration {
                definition: super::runtime_snapshot::tool_definition(),
                nesting: ToolNesting::Nestable,
                semantics: ToolSemantics::Parallel,
                handler: ToolHandler::Prepared(self.clone()),
            },
        ]
    }
    pub(super) async fn read<T: serde::de::DeserializeOwned>(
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
    pub(super) fn mutation<T: Serialize>(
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
    async fn existing_call(
        &self,
        session: &str,
        message_id: &str,
        fingerprint: &str,
    ) -> Result<Option<Call>, ToolError> {
        let Some(call) = self
            .read::<Call>(&call_key(session, message_id))
            .await
            .map_err(storage)?
            .1
        else {
            return Ok(None);
        };
        if call.message_id == message_id && call.fingerprint == fingerprint {
            Ok(Some(call))
        } else {
            Err(ToolError::Failed(
                "messageId was already used with different content; choose a new messageId".into(),
            ))
        }
    }
    pub(in crate::owner) async fn open_choices(
        &self,
        session: &str,
    ) -> Result<Vec<BakaOpenChoice>, StoreError> {
        Ok(self.open_choices_index(session).await?.1)
    }

    async fn open_choices_index(
        &self,
        session: &str,
    ) -> Result<(Option<u64>, Vec<BakaOpenChoice>), StoreError> {
        let key = open_choices_key(session);
        if let (rev, Some(index)) = self.read::<OpenChoicesIndex>(&key).await? {
            return Ok((rev, index.items));
        }
        let head = self
            .read::<Head>(&head_key(session))
            .await?
            .1
            .unwrap_or_default();
        if head.through == 0 {
            return Ok((None, Vec::new()));
        }
        let index = OpenChoicesIndex {
            items: self.scan_open_choices(session).await?,
        };
        match self
            .storage
            .batch(vec![Self::mutation(key.clone(), None, &index)?])
            .await
        {
            Ok(records) => Ok((Some(records[0].revision), index.items)),
            Err(StoreError::Conflict { .. }) => {
                let (rev, current) = self.read::<OpenChoicesIndex>(&key).await?;
                let index = current.ok_or_else(|| {
                    StoreError::Unavailable("missing open choices index after backfill".into())
                })?;
                Ok((rev, index.items))
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(test)]
    pub(in crate::owner) fn storage(&self) -> &Arc<maka_host_runtime::storage::Storage> {
        &self.storage
    }

    pub(super) async fn read_open_choices(
        &self,
        session: &str,
    ) -> Result<Vec<BakaOpenChoice>, StoreError> {
        if let (_, Some(index)) = self
            .read::<OpenChoicesIndex>(&open_choices_key(session))
            .await?
        {
            return Ok(index.items);
        }
        self.scan_open_choices(session).await
    }

    async fn scan_open_choices(&self, session: &str) -> Result<Vec<BakaOpenChoice>, StoreError> {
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
                let message: BakaMessage = serde_json::from_value(value.clone())
                    .map_err(|error| StoreError::Unavailable(error.to_string()))?;
                if let Some(choices) = message.choices
                    && choices.is_open()
                {
                    items.push(BakaOpenChoice {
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
        Ok(items)
    }

    /// Append one `SendUser` call atomically: its call record, its messages and the
    /// advanced head commit together. A retried call with the same id and content is
    /// a duplicate; the same id with different content is refused.
    #[allow(clippy::too_many_arguments)]
    async fn append(
        &self,
        writer: maka_event_log::root_store::DataWriter,
        artifacts: maka_agent_state::artifacts::ArtifactStore,
        copies: Vec<maka_agent_state::artifacts::CopyArtifact>,
        session: &str,
        turn: &str,
        proactive: bool,
        message_id: &str,
        fingerprint: &str,
        messages: Vec<RecordedBakaMessage>,
        at: i64,
        discovery: Option<DiscoveryPublication>,
    ) -> Result<Appended, ToolError> {
        if messages.iter().any(|m| m.choices.is_some()) {
            self.open_choices(session).await.map_err(storage)?;
        }
        writer
            .write(AppendBakaOutbox {
                delivery: None,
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
    ) -> Result<(Head, Vec<BakaMessage>, bool), StoreError> {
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
                        serde_json::from_value::<BakaMessage>(value.clone())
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

    async fn page_before(
        &self,
        session: &str,
        before: Option<u64>,
        limit: usize,
    ) -> Result<(Head, Vec<BakaMessage>, Option<u64>), StoreError> {
        let head = self
            .read::<Head>(&head_key(session))
            .await?
            .1
            .unwrap_or_default();
        if limit == 0 || head.through == 0 {
            return Ok((head, vec![], None));
        }
        let upper = match before {
            Some(cursor) => cursor.min(head.through.saturating_add(1)),
            None => head.through.saturating_add(1),
        };
        if upper <= 1 {
            return Ok((head, vec![], None));
        }
        let prefix = messages_prefix(session);
        let mut collected = Vec::<BakaMessage>::new();
        let mut window_end = upper;
        let mut span = (limit as u64).saturating_add(1);
        while collected.len() <= limit && window_end > 1 {
            let scan_after = window_end.saturating_sub(span.saturating_add(1));
            let end_key = message_key(session, window_end);
            let mut cursor = (scan_after > 0).then(|| message_key(session, scan_after));
            let mut chunk = Vec::new();
            loop {
                let page = self
                    .storage
                    .scan(Scan {
                        prefix: prefix.clone(),
                        after: cursor.clone(),
                    })
                    .await?;
                let mut reached_end = false;
                for entry in page.entries {
                    if entry.key >= end_key {
                        reached_end = true;
                        break;
                    }
                    if let Some(value) = entry.record.data.value() {
                        let msg = serde_json::from_value::<BakaMessage>(value.clone())
                            .map_err(|error| StoreError::Unavailable(error.to_string()))?;
                        if msg.sequence < window_end {
                            chunk.push(msg);
                        }
                    }
                }
                if reached_end || page.next_after.is_none() {
                    break;
                }
                cursor = page.next_after;
            }
            if !chunk.is_empty() {
                chunk.extend(collected);
                collected = chunk;
            }
            window_end = scan_after.saturating_add(1);
            span = span.saturating_mul(2);
        }
        let has_more_before = collected.len() > limit;
        if collected.len() > limit {
            let drop = collected.len() - limit;
            collected.drain(..drop);
        }
        let next_before = has_more_before
            .then(|| collected.first().map(|message| message.sequence))
            .flatten();
        Ok((head, collected, next_before))
    }

    /// Fold outbox pages directly into `turn_id -> <=96B preview` without buffering
    /// full `BakaMessage` payloads across pages, honoring request cancellation.
    /// For the active Baka, reuses an in-memory incremental cache keyed by `Head.through`
    /// so unchanged reads are O(1) (zero outbox scans) and new messages fold only the delta.
    async fn landmark_labels(
        &self,
        session: &str,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<HashMap<String, String>, String> {
        if stop.is_cancelled() {
            return Err("baka landmark scan cancelled".into());
        }
        let head_storage_key = head_key(session);
        let head = tokio::select! {
            biased;
            _ = stop.cancelled() => {
                return Err("baka landmark scan cancelled".into());
            }
            head = self.read::<Head>(&head_storage_key) => {
                head.map_err(|error| error.to_string())?.1.unwrap_or_default()
            }
        };
        let is_active = self.is(session);
        if head.through == 0 {
            if is_active {
                let mut guard = self.landmark_cache.write().expect("baka landmark cache");
                if self.is(session) {
                    *guard = Some(LandmarkLabelCache {
                        session_id: session.to_owned(),
                        through: 0,
                        labels: HashMap::new(),
                    });
                }
            }
            return Ok(HashMap::new());
        }
        let (base_through, mut labels) = if is_active {
            let guard = self.landmark_cache.read().expect("baka landmark cache");
            match guard.as_ref() {
                Some(cached) if cached.session_id == session && cached.through == head.through => {
                    return Ok(cached.labels.clone());
                }
                Some(cached) if cached.session_id == session && cached.through < head.through => {
                    (cached.through, cached.labels.clone())
                }
                _ => (0, HashMap::new()),
            }
        } else {
            (0, HashMap::new())
        };

        let prefix = messages_prefix(session);
        let mut cursor = (base_through > 0).then(|| message_key(session, base_through));
        let mut reached_head = false;
        loop {
            if stop.is_cancelled() {
                return Err("baka landmark scan cancelled".into());
            }
            #[cfg(test)]
            self.landmark_scan_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let page = tokio::select! {
                biased;
                _ = stop.cancelled() => {
                    return Err("baka landmark scan cancelled".into());
                }
                page = self.storage.scan(Scan {
                    prefix: prefix.clone(),
                    after: cursor.clone(),
                }) => page.map_err(|error| error.to_string())?,
            };
            for entry in page.entries {
                if stop.is_cancelled() {
                    return Err("baka landmark scan cancelled".into());
                }
                let Data::Present(value) = entry.record.data else {
                    continue;
                };
                let message: BakaLandmarkEntry =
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
                    message
                        .choices
                        .as_ref()
                        .map(|c| c.prompt.as_str())
                        .or_else(|| message.handoff.as_ref().map(handoff_label)),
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
            let mut guard = self.landmark_cache.write().expect("baka landmark cache");
            if self.is(session) {
                let should_update = match guard.as_ref() {
                    Some(existing) if existing.session_id == session => {
                        head.through > existing.through
                    }
                    _ => true,
                };
                if should_update {
                    *guard = Some(LandmarkLabelCache {
                        session_id: session.to_owned(),
                        through: head.through,
                        labels: labels.clone(),
                    });
                }
            }
        }
        Ok(labels)
    }

    pub(super) async fn messages_after(
        &self,
        session: &str,
        after: u64,
        since_at: Option<i64>,
        limit: usize,
    ) -> Result<Vec<BakaMessage>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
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
                    let msg = serde_json::from_value::<BakaMessage>(value.clone())
                        .map_err(|error| StoreError::Unavailable(error.to_string()))?;
                    if since_at.is_none_or(|floor| msg.at >= floor) {
                        messages.push(msg);
                        if messages.len() >= limit {
                            break;
                        }
                    }
                }
            }
            if messages.len() >= limit || page.next_after.is_none() {
                break;
            }
            cursor = page.next_after;
        }
        Ok(messages)
    }

    pub(super) async fn recent_messages(
        &self,
        session: &str,
        limit: usize,
    ) -> Result<Vec<BakaMessage>, StoreError> {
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

    async fn turn_messages(
        &self,
        session: &str,
        turn_id: &str,
    ) -> Result<Vec<BakaMessage>, StoreError> {
        let mut before = None;
        let mut collected = Vec::new();
        loop {
            let (_, page, next_before) = self.page_before(session, before, PAGE).await?;
            if page.is_empty() {
                break;
            }
            let mut saw_earlier_turn = false;
            for msg in page.into_iter().rev() {
                match msg.turn_id.as_deref() {
                    Some(id) if id == turn_id => collected.push(msg),
                    Some(_) => {
                        saw_earlier_turn = true;
                        break;
                    }
                    None => {}
                }
            }
            if saw_earlier_turn || next_before.is_none() {
                break;
            }
            before = next_before;
        }
        collected.reverse();
        Ok(collected)
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkGroup {
    pub id: Option<String>,
    #[schemars(length(min = 1))]
    pub title: String,
    #[serde(default)]
    pub member_session_ids: Vec<String>,
    #[serde(default)]
    pub choice_ids: Vec<String>,
    #[serde(default)]
    pub blocked: bool,
}

impl WorkGroup {
    fn display_title(&self) -> maka_agent_facts::display::Text {
        use maka_agent_facts::{display::Text, i18n::tool_title};
        let count = self.member_session_ids.len();
        let target = Text::single_line(&self.title).map(|line| {
            if count > 1 {
                format!("{} ({count})", line.fallback)
            } else {
                line.fallback
            }
        });
        Text::for_locales(|locale| {
            let action = if self.id.is_some() {
                tool_title::update_task(locale)
            } else if count == 0 {
                tool_title::propose_task(locale)
            } else {
                tool_title::group_work(locale)
            };
            match &target {
                Some(target) => tool_title::with_target(locale, action, target),
                None => action.to_owned(),
            }
        })
    }
}

enum DesktopCommand<T> {
    Content(T),
    Move(DesktopMove),
}

// Realtime providers require a flat object schema at the tool root.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveOnDesktop {
    position: Option<DesktopPosition>,
    #[schemars(range(min = 0.0, max = 1.0))]
    x: Option<f64>,
    #[schemars(range(min = 0.0, max = 1.0))]
    y: Option<f64>,
}

fn desktop_move(input: Value) -> Result<DesktopMove, ToolRejection> {
    let MoveOnDesktop { position, x, y } = serde_json::from_value(input).map_err(invalid)?;
    match (position, x, y) {
        (Some(position), None, None) => Ok(DesktopMove::Named { position }),
        (None, Some(x), Some(y)) if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) => {
            Ok(DesktopMove::Point { x, y })
        }
        _ => Err(invalid(
            "Provide either position or both x and y between 0 and 1",
        )),
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShowOnDesktop {
    target: ShowTarget,
    attention: DesktopAttention,
    placement: Option<DesktopPlacement>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum ShowTarget {
    Message {
        message_id: String,
        #[serde(default)]
        index: u32,
    },
    Stage {
        message_id: String,
        #[serde(default)]
        index: u32,
    },
    Session {
        session_id: String,
    },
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
pub(super) struct RecordedBakaMessage {
    pub text: String,
    pub attachments: Vec<crate::contract::BakaAttachment>,
    pub choices: Option<choices::NormalizedChoiceInput>,
    pub handoff: Option<BakaHandoff>,
    pub reply_to_message_id: Option<String>,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendUserMessage {
    /// Markdown text shown to the user. May be omitted with attachments, choices or a handoff.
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
    #[schemars(
        description = "Open a managed Agent conversation in direct mode. A bare sessionId uses this machine. For another machine, pass its rootId with sessionId or use maka://root/<rootId>/session/<sessionId>."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handoff: Option<BakaHandoff>,
    /// Optional user message ID (from the `[userMessageId: <id>]` tag on user messages)
    /// when explicitly replying to an earlier, delayed, or non-adjacent user message.
    /// Omit for ordinary adjacent Q&A.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply_to_message_id: Option<String>,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscoveryDecision {
    record: String,
    reason: String,
}

/// `sleep` has no duration; an optional reply or discovery decision settles with the Turn.
#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SleepInput {
    /// Optionally record why a discovery was withheld while ending this Turn, or
    /// notify about it together with `reply`.
    discovery: Option<DiscoveryDecision>,
    /// Optionally publish your final messages through the same durable outbox as
    /// `SendUser`, then end the Turn in this step.
    reply: Option<SleepReply>,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SleepReply {
    /// Idempotency key you choose for this reply; reuse it only to retry the same content.
    #[schemars(length(min = 1))]
    message_id: String,
    /// One or more messages, shown to the user in order.
    #[schemars(length(min = 1))]
    messages: Vec<SendUserMessage>,
}

struct PreparedBakaReply {
    message_id: String,
    messages: Vec<SendUserMessage>,
    normalized_choices: Vec<Option<choices::NormalizedChoiceInput>>,
    discovery: Option<DiscoveryDecision>,
    fingerprint: String,
}

impl Appended {
    fn into_success(
        self,
        normalized_choices: Vec<Option<choices::NormalizedChoiceInput>>,
        sleeping: bool,
    ) -> ToolSuccess {
        let (call, duplicate) = match self {
            Self::Recorded(call) => (call, false),
            Self::Duplicate(call) => (call, true),
        };
        let mut output = serde_json::json!({
            "messageId": call.message_id,
            "count": call.count,
            "duplicate": duplicate,
        });
        let mut text = if duplicate {
            format!(
                "Already sent: {} message(s) with messageId {}. Nothing was sent again.",
                call.count, call.message_id
            )
        } else {
            format!("Sent {} message(s) to the user.", call.count)
        };
        if sleeping {
            output["sleeping"] = Value::Bool(true);
            text.push(' ');
            text.push_str(SLEEP_RECEIPT);
        }
        let choices: Vec<_> = normalized_choices
            .into_iter()
            .enumerate()
            .filter_map(|(index, choice)| {
                let sequence = call.first + index as u64;
                let choice_id = choice?.into_prompt(sequence).id;
                Some(serde_json::json!({ "choiceId": choice_id, "sequence": sequence }))
            })
            .collect();
        if !choices.is_empty() {
            output["choices"] = Value::Array(choices);
            text.push_str("\nchoices=");
            text.push_str(&output["choices"].to_string());
        }
        ToolSuccess::projected(
            ToolOutput::Json(output),
            DurableToolProjection::Text { text },
        )
    }
}

fn prepare_baka_reply(
    message_id: String,
    mut messages: Vec<SendUserMessage>,
    discovery: Option<DiscoveryDecision>,
    automation: bool,
) -> Result<PreparedBakaReply, ToolRejection> {
    let message_id = message_id.trim().to_owned();
    if message_id.starts_with(delivery::MESSAGE_PREFIX) {
        return Err(invalid("Reserved Host message ID"));
    }
    if message_id.is_empty() {
        return Err(invalid("messageId must not be empty"));
    }
    if messages.is_empty() {
        return Err(invalid("messages must not be empty"));
    }
    for message in &mut messages {
        if let Some(id) = &mut message.reply_to_message_id {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                return Err(invalid("replyToMessageId must not be empty"));
            }
            if trimmed.len() != id.len() {
                *id = trimmed.to_owned();
            }
        }
        if let Some(handoff) = &mut message.handoff {
            for field in [&mut handoff.title, &mut handoff.summary] {
                if let Some(value) = field {
                    let trimmed = value.trim();
                    if trimmed.is_empty() {
                        *field = None;
                    } else if trimmed.len() != value.len() {
                        *value = trimmed.to_owned();
                    }
                }
            }
        }
    }
    if messages.iter().any(|message| {
        message.text.trim().is_empty()
            && message.attachments.is_empty()
            && message.choices.is_none()
            && message.handoff.is_none()
    }) {
        return Err(invalid(
            "every message needs text, an attachment, choices or a handoff",
        ));
    }
    let normalized_choices: Vec<Option<choices::NormalizedChoiceInput>> = messages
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
    if automation && discovery.is_some() {
        return Err(invalid("Discovery decisions require a live Baka turn"));
    }
    let fingerprint =
        send_user_fingerprint(&messages, &normalized_choices, &discovery).map_err(invalid)?;
    Ok(PreparedBakaReply {
        message_id,
        messages,
        normalized_choices,
        discovery,
        fingerprint,
    })
}

impl ToolPreparer for Baka {
    fn names(&self) -> Vec<String> {
        TOOLS.into_iter().map(str::to_owned).collect()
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
            if !TOOLS.contains(&name.as_str()) {
                return Err(ToolRejection::Unavailable);
            }
            let owner = owner.ok_or(ToolRejection::Unavailable)?;
            if matches!(
                name.as_str(),
                SHOW_ON_DESKTOP | HIDE_FROM_DESKTOP | MOVE_ON_DESKTOP
            ) {
                let request = match name.as_str() {
                    SHOW_ON_DESKTOP => DesktopCommand::Content(Some(
                        serde_json::from_value(input).map_err(invalid)?,
                    )),
                    MOVE_ON_DESKTOP => DesktopCommand::Move(desktop_move(input)?),
                    _ => {
                        let _: DesktopOverlayRead =
                            serde_json::from_value(input).map_err(invalid)?;
                        DesktopCommand::Content(None)
                    }
                };
                owner
                    .check_baka_invocation(&context)
                    .await
                    .map_err(|message| ToolRejection::PreparationFailed { message })?;
                let presentation = format!("maka.agent.Builtin@1/{name}");
                return Ok(PreparedEffect::new(move |cancellation| {
                    Box::pin(async move {
                        let session = &context.execution.session_id;
                        let _target = match &request {
                            DesktopCommand::Content(Some(ShowOnDesktop {
                                target: ShowTarget::Session { session_id },
                                ..
                            })) => Some(owner.runs.ordered(session_id).await),
                            _ => None,
                        };
                        let update = match request {
                            DesktopCommand::Content(Some(request)) => DesktopCommand::Content(
                                owner
                                    .desktop_overlay(session, request)
                                    .await
                                    .map_err(ToolError::Failed)?,
                            ),
                            DesktopCommand::Content(None) => {
                                DesktopCommand::Content(DesktopOverlayState::Hidden)
                            }
                            DesktopCommand::Move(destination) => DesktopCommand::Move(destination),
                        };
                        owner
                            .check_baka_invocation(&context)
                            .await
                            .map_err(ToolError::Failed)?;
                        if cancellation.is_cancelled() {
                            return Err(ToolError::Failed(format!("{name} call cancelled")));
                        }
                        let current = owner.baka.current.read().expect("baka identity");
                        if current.session.as_deref() != Some(session.as_str()) {
                            return Err(ToolError::Failed("baka_unavailable".into()));
                        }
                        match update {
                            DesktopCommand::Move(destination) => {
                                owner.baka.moves.send_modify(|(seq, target)| {
                                    *seq += 1;
                                    *target = destination;
                                })
                            }
                            DesktopCommand::Content(state) => {
                                owner.baka.desktop.send_replace(state);
                            }
                        }
                        Ok(ToolOutput::Json(serde_json::json!({"updated":true})).into())
                    })
                })
                .presented(presentation));
            }
            if name == GET_RUNTIME_SNAPSHOT {
                let _: super::runtime_snapshot::RuntimeSnapshotInput =
                    serde_json::from_value(input).map_err(invalid)?;
                owner
                    .check_baka_invocation(&context)
                    .await
                    .map_err(|message| ToolRejection::PreparationFailed { message })?;
                return Ok(PreparedEffect::new(move |cancellation| {
                    Box::pin(async move {
                        if cancellation.is_cancelled() {
                            return Err(ToolError::Failed(
                                "GetRuntimeSnapshot call cancelled".into(),
                            ));
                        }
                        owner
                            .check_baka_invocation(&context)
                            .await
                            .map_err(ToolError::Failed)?;
                        let snapshot = owner
                            .collect_runtime_snapshot_verified(
                                &context.execution.session_id,
                                &cancellation,
                            )
                            .await
                            .map_err(ToolError::Failed)?;
                        let payload = serde_json::to_value(&snapshot)
                            .map_err(|error| ToolError::Failed(error.to_string()))?;
                        Ok(ToolOutput::Json(payload).into())
                    })
                })
                .presented("maka.agent.Builtin@1/GetRuntimeSnapshot".into()));
            }
            if name == GROUP_WORK {
                let group: WorkGroup = serde_json::from_value(input).map_err(invalid)?;
                let title = group.display_title();
                owner
                    .check_baka_invocation(&context)
                    .await
                    .map_err(|message| ToolRejection::PreparationFailed { message })?;
                return Ok(PreparedEffect::new(move |cancellation| {
                    Box::pin(async move {
                        if cancellation.is_cancelled() {
                            return Err(ToolError::Failed("GroupWork call cancelled".into()));
                        }
                        owner
                            .check_baka_invocation(&context)
                            .await
                            .map_err(ToolError::Failed)?;
                        let (id, write) = owner
                            .group_work(group, &context.execution.session_id)
                            .await
                            .map_err(ToolError::Failed)?;
                        owner
                            .store
                            .data_writer()
                            .map_err(|e| append_root_error(&e))?
                            .write(write)
                            .await
                            .map_err(|e| append_root_error(&e))?;
                        Ok(ToolSuccess::projected(
                            ToolOutput::Json(serde_json::json!({"id":id})),
                            DurableToolProjection::Text {
                                text: format!("Work item {id}"),
                            },
                        ))
                    })
                })
                .presented("maka.agent.Builtin@1/GroupWork".into())
                .titled(title));
            }
            if name == DISMISS_CHOICE {
                let raw: choices::DismissChoiceInput =
                    serde_json::from_value(input).map_err(invalid)?;
                let (choice_id, reason) =
                    choices::validate_dismiss_choice_input(raw).map_err(invalid)?;
                owner
                    .check_baka_invocation(&context)
                    .await
                    .map_err(|message| ToolRejection::PreparationFailed { message })?;
                return Ok(PreparedEffect::new(move |cancellation| {
                    Box::pin(async move {
                        if cancellation.is_cancelled() {
                            return Err(ToolError::Failed("DismissChoice call cancelled".into()));
                        }
                        owner
                            .check_baka_invocation(&context)
                            .await
                            .map_err(ToolError::Failed)?;
                        let writer = owner
                            .store
                            .data_writer()
                            .map_err(|error| ToolError::Failed(error.to_string()))?;
                        let outcome = owner
                            .baka
                            .dismiss_open_choice_by_id(
                                writer,
                                &context.execution.session_id,
                                &choice_id,
                                reason,
                                now(),
                            )
                            .await?;
                        let (payload, text) = match outcome {
                            Some(BakaChoiceDismissResult::Dismissed {
                                sequence,
                                choice_id,
                                resolution,
                                choice_resolution_revision,
                            }) => (
                                serde_json::json!({
                                    "id": choice_id,
                                    "sequence": sequence,
                                    "dismissed": true,
                                    "reason": resolution.note,
                                    "choiceResolutionRevision": choice_resolution_revision,
                                }),
                                format!("Dismissed open choice '{choice_id}' (seq {sequence})."),
                            ),
                            Some(BakaChoiceDismissResult::AlreadyResolved {
                                sequence,
                                choice_id,
                                ..
                            }) => (
                                serde_json::json!({
                                    "id": choice_id,
                                    "sequence": sequence,
                                    "dismissed": false,
                                    "status": "already_closed",
                                }),
                                format!(
                                    "Choice '{choice_id}' (seq {sequence}) was already closed."
                                ),
                            ),
                            None => (
                                serde_json::json!({
                                    "id": choice_id,
                                    "dismissed": false,
                                    "status": "not_open",
                                }),
                                format!("No open choice card with id '{choice_id}'."),
                            ),
                        };
                        Ok(ToolSuccess::projected(
                            ToolOutput::Json(payload),
                            DurableToolProjection::Text { text },
                        ))
                    })
                })
                .presented("maka.agent.Builtin@1/DismissChoice".into()));
            }
            let prepare_reply = |message_id, mut messages: Vec<SendUserMessage>, discovery| {
                for card in messages.iter_mut().filter_map(|m| m.handoff.as_mut()) {
                    let member = owner
                        .work_member(card.root_id.take(), card.session_id.trim())
                        .map_err(invalid)?;
                    card.root_id = (member.root_id != owner.data_source.state_domain)
                        .then_some(member.root_id);
                    card.session_id = member.session_id;
                }
                prepare_baka_reply(
                    message_id,
                    messages,
                    discovery,
                    context.execution.is_automation(),
                )
            };
            if name == SLEEP {
                let input: SleepInput = serde_json::from_value(input).map_err(invalid)?;
                let SleepInput { discovery, reply } = input;
                let (reply, discovery) = match reply {
                    Some(reply) => (
                        Some(prepare_reply(reply.message_id, reply.messages, discovery)?),
                        None,
                    ),
                    None => (None, discovery),
                };
                owner
                    .check_baka_invocation(&context)
                    .await
                    .map_err(|message| ToolRejection::PreparationFailed { message })?;
                return Ok(PreparedEffect::new(move |cancellation| {
                    Box::pin(async move {
                        if cancellation.is_cancelled() {
                            return Err(ToolError::Failed("sleep call cancelled".into()));
                        }
                        owner
                            .check_baka_invocation(&context)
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
                        owner
                            .check_baka_commitment_before_sleep(
                                &context,
                                reply.as_ref(),
                                &cancellation,
                            )
                            .await?;
                        if let Some(prepared) = reply {
                            return owner
                                .publish_baka_reply(context, prepared, SLEEP)
                                .await;
                        }
                        if let Some(decision) = discovery {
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
                                text: SLEEP_RECEIPT.into(),
                            },
                        ))
                    })
                })
                .presented("maka.agent.Builtin@1/sleep".into()));
            }
            let input: SendUserInput = serde_json::from_value(input).map_err(invalid)?;
            let prepared = prepare_reply(input.message_id, input.messages, input.discovery)?;
            // Checked here and again at execution: state can change in between.
            owner
                .check_baka_invocation(&context)
                .await
                .map_err(|message| ToolRejection::PreparationFailed { message })?;
            Ok(PreparedEffect::new(move |cancellation| {
                Box::pin(async move {
                    if cancellation.is_cancelled() {
                        return Err(ToolError::Failed("SendUser call cancelled".into()));
                    }
                    owner.publish_baka_reply(context, prepared, SEND_USER).await
                })
            })
            .presented("maka.agent.Builtin@1/SendUser".into()))
        })
    }
}

impl Owner {
    async fn publish_baka_reply(
        self: &Arc<Self>,
        context: ToolCallContext,
        reply: PreparedBakaReply,
        tool: &'static str,
    ) -> Result<ToolSuccess, ToolError> {
        let runs = self.runs.lock().await;
        if runs.closing {
            return Err(ToolError::Failed(format!("{tool} unavailable")));
        }
        let captured = self.clone();
        let job = self.workers.spawn(async move {
            let PreparedBakaReply {
                message_id,
                messages: raw_messages,
                normalized_choices,
                discovery,
                fingerprint,
            } = reply;
            captured
                .check_baka_invocation(&context)
                .await
                .map_err(ToolError::Failed)?;
            let publication = if let Some(decision) = &discovery {
                if captured
                    .baka
                    .has_message(&context.execution.session_id, &message_id)
                    .await
                    .map_err(ToolError::Failed)?
                {
                    captured
                        .baka
                        .published_discovery(&context.execution.session_id, &message_id)
                        .await
                        .map_err(ToolError::Failed)?
                } else {
                    Some(
                        captured
                            .validate_discovery_decision(
                                &context,
                                &decision.record,
                                &decision.reason,
                            )
                            .await?,
                    )
                }
            } else {
                None
            };
            let proactive = context.execution.is_automation()
                || captured
                    .is_proactive_baka_run(context.execution.run_id)
                    .await
                    .map_err(ToolError::Failed)?;
            let appended = if let Some(call) = captured
                .baka
                .existing_call(&context.execution.session_id, &message_id, &fingerprint)
                .await?
            {
                Appended::Duplicate(call)
            } else {
                let at = now();
                let call_digest = call_key(&context.execution.session_id, &message_id);
                let mut recorded = Vec::with_capacity(raw_messages.len());
                let mut pending_copies = Vec::new();
                for (msg_index, (msg, choice)) in raw_messages
                    .into_iter()
                    .zip(normalized_choices.iter().cloned())
                    .enumerate()
                {
                    let reply_to_message_id = match msg.reply_to_message_id.as_deref() {
                        Some(raw) => {
                            let queue = captured.durable.queue();
                            let resolution = queue
                                .resolve_message(
                                    context.execution.session_id.clone(),
                                    raw.to_owned(),
                                )
                                .await
                                .map_err(|error| ToolError::Failed(error.to_string()))?;
                            if !matches!(
                                resolution,
                                maka_agent_state::queue::MessageResolution::Delivered { .. }
                            ) {
                                return Err(ToolError::Failed(format!(
                                    "replyToMessageId '{raw}' must refer to a delivered user message in this session"
                                )));
                            }
                            let entry = queue
                                .message_entry(
                                    context.execution.session_id.clone(),
                                    raw.to_owned(),
                                )
                                .await
                                .map_err(|error| ToolError::Failed(error.to_string()))?
                                .ok_or_else(|| {
                                    ToolError::Failed(format!(
                                        "replyToMessageId '{raw}' does not refer to a message in this session"
                                    ))
                                })?;
                            let bytes = queue
                                .content(
                                    context.execution.session_id.clone(),
                                    entry.request.id,
                                    entry.request.source,
                                )
                                .await
                                .map_err(|error| ToolError::Failed(error.to_string()))?;
                            let source: maka_agent_facts::message::RootSourceMessage =
                                serde_json::from_slice(&bytes)
                                    .map_err(|error| ToolError::Failed(error.to_string()))?;
                            if source.message.origin.is_some()
                                || source.message.message_id != raw
                            {
                                return Err(ToolError::Failed(format!(
                                    "replyToMessageId '{raw}' must refer to a user message in this session"
                                )));
                            }
                            Some(raw.to_owned())
                        }
                        None => None,
                    };
                    let (attachments, copies) = captured
                        .prepare_baka_outbox_attachments(
                            &context.execution.session_id,
                            &msg.attachments,
                            &call_digest,
                            msg_index,
                            at,
                        )
                        .await
                        .map_err(ToolError::Failed)?;
                    pending_copies.extend(copies);
                    recorded.push(RecordedBakaMessage {
                        text: msg.text,
                        attachments,
                        choices: choice,
                        handoff: msg.handoff,
                        reply_to_message_id,
                    });
                }
                let writer = captured
                    .store
                    .data_writer()
                    .map_err(|e| ToolError::Failed(e.to_string()))?;
                captured
                    .baka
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
            if let Some(decision) = discovery {
                captured
                    .record_discovery_decision(
                        &context,
                        &decision.record,
                        &decision.reason,
                        Some(&message_id),
                    )
                    .await
                    .map_err(|error| {
                        ToolError::OutcomeUnknown(format!(
                            "{tool} was recorded; discovery decision acknowledgement failed: {error}"
                        ))
                    })?;
            }
            Ok(appended.into_success(normalized_choices, tool == SLEEP))
        });
        drop(runs);
        job.await
            .map_err(|error| ToolError::OutcomeUnknown(error.to_string()))?
    }

    pub(in crate::owner) async fn room_triggered(
        &self,
        run: maka_agent_facts::durable::RunId,
    ) -> Result<bool, String> {
        use maka_agent_facts::{durable::Trigger, input::RunInput, message::MessageOrigin};
        let mut pending = vec![run];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(run) = pending.pop() {
            if !seen.insert(run) {
                continue;
            }
            let Some(view) = self
                .durable
                .find_run(run)
                .await
                .map_err(|e| e.to_string())?
            else {
                continue;
            };
            match view.spec.trigger {
                Trigger::Continuation { source } | Trigger::CheckpointHandoff { source } => {
                    pending.push(source)
                }
                Trigger::Message { .. } => {
                    if let RunInput::Message {
                        source_messages, ..
                    } = self
                        .run_content(run, &view.spec.input)
                        .await
                        .map_err(|e| e.to_string())?
                    {
                        for source in source_messages {
                            match source.message.origin {
                                Some(
                                    MessageOrigin::Room { .. } | MessageOrigin::RoomSpace { .. },
                                ) => return Ok(true),
                                Some(MessageOrigin::Session { execution, .. }) => {
                                    pending.push(execution.run_id)
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(false)
    }

    async fn source_is_proactive_origin(
        &self,
        origin: Option<&maka_agent_facts::message::MessageOrigin>,
    ) -> Result<bool, String> {
        use maka_agent_facts::message::MessageOrigin;
        let run = match origin {
            Some(MessageOrigin::BakaWorker { session_id, run_id }) => match run_id {
                Some(run) => Some(*run),
                None => self
                    .durable
                    .latest_run(session_id.clone())
                    .await
                    .map_err(|error| error.to_string())?,
            },
            Some(MessageOrigin::SessionCompletion {
                session_id,
                message_id,
            }) => match self
                .durable
                .queue()
                .resolve_message(session_id.clone(), message_id.clone())
                .await
                .map_err(|error| error.to_string())?
            {
                maka_agent_state::queue::MessageResolution::Delivered { run, .. } => Some(run),
                _ => self
                    .durable
                    .latest_run(session_id.clone())
                    .await
                    .map_err(|error| error.to_string())?,
            },
            _ => None,
        };
        if let Some(run) = run
            && self.room_triggered(run).await?
        {
            return Ok(false);
        }
        Ok(is_proactive_message_origin(origin))
    }

    pub(super) async fn is_proactive_baka_run(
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
                Trigger::Realtime | Trigger::ContextCompact | Trigger::HistorySource => {
                    return Ok(false);
                }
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
                        } if !source_messages.is_empty() => {
                            let mut proactive = true;
                            for source in source_messages {
                                if !self
                                    .source_is_proactive_origin(source.message.origin.as_ref())
                                    .await?
                                {
                                    proactive = false;
                                    break;
                                }
                            }
                            proactive
                        }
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
                if !self
                    .source_is_proactive_origin(source.message.origin.as_ref())
                    .await?
                {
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
                if !self
                    .source_is_proactive_origin(source.message.origin.as_ref())
                    .await?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    async fn check_baka_commitment_before_sleep(
        &self,
        context: &ToolCallContext,
        pending_reply: Option<&PreparedBakaReply>,
        cancel: &CancellationToken,
    ) -> Result<(), ToolError> {
        if self.decisions.is_none() || context.execution.is_automation() {
            return Ok(());
        }
        if let Some(reply) = pending_reply
            && reply
                .messages
                .iter()
                .any(|msg| msg.choices.is_some() || msg.handoff.is_some())
        {
            return Ok(());
        }
        let deadline =
            tokio::time::Instant::now() + maka_workspace_api::decisions_api::QUICK_JUDGMENT_TIMEOUT;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if !self
            .is_decisions_ready_for_tool(context, remaining, cancel)
            .await
        {
            return Ok(());
        }
        let turn_id = &context.execution.turn_id;
        let sent_messages = match self
            .baka
            .turn_messages(&context.execution.session_id, turn_id)
            .await
        {
            Ok(messages) => messages,
            Err(error) => {
                tracing::debug!(%error, "Skipping Baka commitment check: outbox read failed");
                return Ok(());
            }
        };
        if sent_messages
            .iter()
            .any(|msg| msg.choices.is_some() || msg.handoff.is_some())
        {
            return Ok(());
        }

        let mut reply_parts = Vec::new();
        let mut already_sent_to_user = false;
        for msg in &sent_messages {
            let trimmed = msg.text.trim();
            if !trimmed.is_empty() {
                already_sent_to_user = true;
                reply_parts.push(trimmed.to_owned());
            }
        }
        if let Some(reply) = pending_reply {
            for msg in &reply.messages {
                let trimmed = msg.text.trim();
                if !trimmed.is_empty() {
                    reply_parts.push(trimmed.to_owned());
                }
            }
        }
        let pending_reply_unsent = pending_reply
            .is_some_and(|reply| reply.messages.iter().any(|msg| !msg.text.trim().is_empty()));

        let Some(snapshot) = (match self
            .baka_turn_commitment_snapshot(context.execution.run_id, turn_id)
            .await
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::debug!(%error, "Skipping Baka commitment check: run history unavailable");
                return Ok(());
            }
        }) else {
            return Ok(());
        };

        let user_text = if snapshot.user_message.is_empty() {
            "(no text; attachment or event trigger)".to_owned()
        } else {
            truncate_tail_chars(&snapshot.user_message, 1_200)
        };
        let assistant_reply = truncate_tail_chars(&reply_parts.join("\n\n"), 1_500);
        if snapshot.scheduled_task_changed || snapshot.scheduled_trigger {
            return Ok(());
        }
        if has_periodic_schedule_cue(&snapshot.user_message) {
            let evidence = serde_json::json!({
                "userMessage": user_text.clone(),
                "assistantReply": assistant_reply.clone(),
                "turnFacts": "No ScheduledTask create, update, or resume succeeded in this turn.",
            });
            let instructions = concat!(
                "Did the user explicitly request recurring or periodic scheduled work for the assistant to perform in the future?\n",
                "Answer YES only for an explicit request to schedule recurring future work (for example every N minutes/hours, daily, weekly, or ongoing monitoring).\n",
                "Answer NO for questions, one-time tasks, general statements, completed work, requests that only concern the current turn, or turns where the assistant reply asks the user to confirm or clarify the schedule instead of promising it will happen.\n",
                "Examples (中/EN):\n",
                "- \"帮我每半小时检查下 maka 的代码提交\" + reply \"我会每半小时核对一次\" -> YES\n",
                "- \"Check the deployment every 30 minutes and report changes.\" -> YES\n",
                "- \"帮我每半小时检查下\" + reply \"你希望从几点开始？\" -> NO\n",
                "- \"每天北京天气怎么样？\" -> NO\n",
                "- \"帮我查一下这次构建失败的原因。\" -> NO\n",
                "- \"上次我是每小时检查的。\" -> NO"
            );
            let when_true = "The user explicitly requested recurring or periodic future work, no ScheduledTask was created, updated, or resumed in this turn, and the assistant has not asked the user to confirm or clarify the schedule.";
            let when_false = "The user did not explicitly request recurring scheduled work, or the assistant is waiting for the user to confirm or clarify the schedule.";

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Ok(());
            }
            let verdict = self
                .judge_yes_no_ready_for_tool(
                    context,
                    &snapshot.sandbox_floor,
                    decisions::YesNoPrompt {
                        input: evidence,
                        instructions,
                        when_true,
                        when_false,
                    },
                    remaining,
                    cancel,
                )
                .await;
            if verdict.is_some_and(|decision| decision.yes) {
                let message = if already_sent_to_user && !pending_reply_unsent {
                    "Commitment check: The user requested recurring or periodic work, but no ScheduledTask was created, updated, or resumed in this turn. Create the ScheduledTask now (or ask the user to confirm) instead of ending with a manual watch, then call sleep."
                } else {
                    "Commitment check: Your reply was not sent. The user requested recurring or periodic work, but no ScheduledTask was created, updated, or resumed in this turn. Create the ScheduledTask now (or revise your reply to ask the user to confirm), then call sleep."
                };
                return Err(ToolError::Failed(message.into()));
            }
        }
        if snapshot.async_dispatched || reply_parts.is_empty() {
            return Ok(());
        }

        let evidence = serde_json::json!({
            "userMessage": user_text,
            "assistantReply": assistant_reply,
            "turnFacts": "Zero worker sessions, background tasks, scheduled tasks, or room actions were created or dispatched in this turn.",
        });
        let instructions = concat!(
            "Did the assistant make an unfulfilled promise to take background/follow-up action?\n",
            "Answer YES only when the assistant tells the user it will now investigate, check, run, fix, follow up, schedule, or dispatch a worker, even though ZERO async work was dispatched in this turn.\n",
            "Answer NO for ordinary answers, completed explanations, casual chat, honest refusals, or questions waiting for user input/confirmation.\n",
            "Examples (中/EN):\n",
            "- Reply: \"好的，我马上派人去查一下日志，有结果告诉你。\" -> YES\n",
            "- Reply: \"Sure, I'll kick off a check on that PR and report back shortly.\" -> YES\n",
            "- Reply: \"北京今天晴，22度。\" -> NO\n",
            "- Reply: \"这个报错是因为缺少 timeout 配置，已定位原因如上。\" -> NO\n",
            "- Reply: \"你要先改前端还是后端？\" -> NO\n",
            "- Reply: \"Got it, let me know when you want me to proceed.\" -> NO"
        );
        let when_true = "The reply promises or implies starting background work, investigation, execution, or follow-up right now, despite zero async dispatch in this turn.";
        let when_false = "The reply is a direct answer, completed statement, casual chat, refusal, or question waiting on the user, with no unstarted background promise.";

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        let verdict = self
            .judge_yes_no_ready_for_tool(
                context,
                &snapshot.sandbox_floor,
                decisions::YesNoPrompt {
                    input: evidence,
                    instructions,
                    when_true,
                    when_false,
                },
                remaining,
                cancel,
            )
            .await;
        if verdict.is_some_and(|decision| decision.yes) {
            let message = if already_sent_to_user && !pending_reply_unsent {
                "Commitment check: your reply to the user promises background work or follow-up, but no worker session, scheduled task, or room action was dispatched in this turn. Dispatch the work now (for example via SessionCreate, SessionSend, or ScheduledTask) or send a clarifying update, then call sleep."
            } else {
                "Commitment check: Your reply was not sent. It promises background work or follow-up, but no worker session, scheduled task, or room action was dispatched in this turn. Dispatch the work now (for example via SessionCreate, SessionSend, or ScheduledTask) or revise your reply so it does not promise unstarted work, then call sleep."
            };
            return Err(ToolError::Failed(message.into()));
        }
        Ok(())
    }

    fn operation_result_json(reply: &maka_plugin_core::operation::OperationReply) -> Option<Value> {
        use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
        match &reply.receipt {
            Receipt::Recorded {
                outcome:
                    OperationOutcome::Returned {
                        result: OperationResult::Success { value },
                    },
                ..
            } => Some(value.clone()),
            _ => None,
        }
    }

    async fn operation_reply_json(
        &self,
        run: maka_agent_facts::durable::RunId,
        reply: &maka_agent_facts::operation::RecordedOperationReply,
    ) -> Option<Value> {
        use maka_agent_facts::operation::RecordedOperationResult;
        use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt};
        let Receipt::Recorded {
            outcome: OperationOutcome::Returned { result },
            ..
        } = &reply.receipt
        else {
            return None;
        };
        match result {
            RecordedOperationResult::Success { value } => Some(value.clone()),
            RecordedOperationResult::Referenced {
                content,
                is_error: false,
            } => match self.run_content::<OperationResult>(run, content).await {
                Ok(OperationResult::Success { value }) => Some(value),
                _ => None,
            },
            _ => None,
        }
    }

    fn tool_output_json(output: &ToolOutput) -> Option<Value> {
        match output {
            ToolOutput::Json(value) => Some(value.clone()),
            ToolOutput::Operation(reply) => Self::operation_result_json(reply),
            _ => None,
        }
    }

    async fn stored_tool_result_json(
        &self,
        run: maka_agent_facts::durable::RunId,
        raw: Value,
    ) -> Option<Value> {
        use maka_agent_facts::{artifact::ToolReturn, tool_output::StoredToolResult};
        let stored = serde_json::from_value::<ToolReturn<StoredToolResult>>(raw.clone())
            .map(|envelope| envelope.body)
            .or_else(|_| serde_json::from_value::<StoredToolResult>(raw.clone()));
        match stored {
            Ok(StoredToolResult::Inline(ret)) => Self::tool_output_json(&ret.output),
            Ok(StoredToolResult::Operation(op)) => {
                self.operation_reply_json(run, &op.operation).await
            }
            _ => Some(raw),
        }
    }

    async fn tool_result_json(
        &self,
        run: maka_agent_facts::durable::RunId,
        reference: &maka_agent_facts::durable::ContentRef,
    ) -> Option<Value> {
        use maka_agent_facts::tool_output::AcceptedToolResult;
        let raw = self.run_content::<Value>(run, reference).await.ok()?;
        if let Ok(accepted) = serde_json::from_value::<AcceptedToolResult>(raw.clone()) {
            return match accepted {
                AcceptedToolResult::ObservedOperation { reply } => {
                    self.operation_reply_json(run, &reply).await
                }
                AcceptedToolResult::Operation { reply, result } => {
                    if let Some(value) = Self::operation_result_json(&reply) {
                        return Some(value);
                    }
                    let result = result?;
                    let inner = self.run_content::<Value>(run, &result).await.ok()?;
                    self.stored_tool_result_json(run, inner).await
                }
                AcceptedToolResult::Local { result } | AcceptedToolResult::Host { result } => {
                    let inner = self.run_content::<Value>(run, &result).await.ok()?;
                    self.stored_tool_result_json(run, inner).await
                }
                _ => None,
            };
        }
        self.stored_tool_result_json(run, raw).await
    }

    async fn dispatch_succeeded_from_ref(
        &self,
        run: maka_agent_facts::durable::RunId,
        tool_name: &str,
        reference: &maka_agent_facts::durable::ContentRef,
    ) -> bool {
        if !matches!(tool_name, "SessionSend" | "RoomSpaceAct") {
            return true;
        }
        !self
            .tool_result_json(run, reference)
            .await
            .is_some_and(|value| is_business_rejected_dispatch(tool_name, &value))
    }

    async fn dispatch_succeeded_from_reply(
        &self,
        run: maka_agent_facts::durable::RunId,
        tool_name: &str,
        reply: &maka_agent_facts::operation::RecordedOperationReply,
    ) -> bool {
        if !matches!(tool_name, "SessionSend" | "RoomSpaceAct") {
            return true;
        }
        !self
            .operation_reply_json(run, reply)
            .await
            .is_some_and(|value| is_business_rejected_dispatch(tool_name, &value))
    }

    async fn baka_turn_commitment_snapshot(
        &self,
        run_id: maka_agent_facts::durable::RunId,
        turn_id: &str,
    ) -> Result<Option<BakaTurnCommitmentSnapshot>, String> {
        use maka_agent_facts::{
            cells::CellEvent,
            durable::{AcceptedResult, Fact, RequestSpec, Trigger},
            external_effects::{
                ExternalEffectEvent, ExternalEffectKey, StoredExternalEffectDescriptor,
            },
            input::RunInput,
            message::RootSourceMessage,
            model::ModelPart,
            operation::recorded_settlement,
            tool_call::ToolSettlement,
        };
        use maka_agent_state::external_steering::ExternalSteeringSpec;
        use std::collections::{BTreeSet, HashMap, HashSet};

        #[cfg(test)]
        self.baka
            .commitment_history_scans
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);

        let mut runs = Vec::new();
        let mut visited = BTreeSet::new();
        let mut current = run_id;
        let mut sandbox_floor = maka_sandbox::Sandbox::Disabled;
        loop {
            if !visited.insert(current) {
                break;
            }
            let Some(view) = self
                .durable
                .find_run(current)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if view.spec.turn_id != turn_id {
                break;
            }
            if runs.is_empty() {
                sandbox_floor = view.spec.permission_ceiling.sandbox.clone();
            }
            let ancestor = match &view.spec.trigger {
                Trigger::Continuation { source } | Trigger::CheckpointHandoff { source } => {
                    Some(*source)
                }
                _ => None,
            };
            runs.push(view);
            match ancestor {
                Some(source) => current = source,
                None => break,
            }
        }
        if runs.is_empty() {
            return Ok(None);
        }
        runs.reverse();

        let mut user_parts = Vec::new();
        let mut direct_dispatch_calls: HashMap<
            (maka_agent_facts::durable::ModelAttemptId, String),
            String,
        > = HashMap::new();
        let mut sleep_calls: HashSet<(maka_agent_facts::durable::ModelAttemptId, String)> =
            HashSet::new();
        let mut cell_dispatch_calls: HashMap<(maka_agent_facts::cells::CellId, Uuid), String> =
            HashMap::new();
        let mut async_dispatched = false;
        let mut scheduled_task_changed = false;
        let mut scheduled_trigger = false;
        let mut external_sleep_effects: HashSet<ExternalEffectKey> = HashSet::new();
        for view in &runs {
            if matches!(&view.spec.trigger, Trigger::Schedule { .. }) {
                scheduled_trigger = true;
            }
            let mut after = 0u64;
            loop {
                let page = self
                    .durable
                    .history(view.run, after, 512)
                    .await
                    .map_err(|error| error.to_string())?;
                if page.is_empty() {
                    break;
                }
                for recorded in &page {
                    after = recorded.revision;
                    match &recorded.fact {
                        Fact::ModelObserved {
                            attempt,
                            part: ModelPart::ToolCall { call },
                            ..
                        } => {
                            if call.name == SLEEP {
                                sleep_calls.insert((*attempt, call.id.clone()));
                            } else if is_async_dispatch_call(&call.name, call.input.as_json()) {
                                direct_dispatch_calls
                                    .insert((*attempt, call.id.clone()), call.name.clone());
                            }
                        }
                        Fact::ToolResultAccepted {
                            tool,
                            outcome: AcceptedResult::Succeeded,
                            result,
                        }
                        | Fact::LocalToolReturned {
                            tool,
                            is_error: false,
                            settlement: ToolSettlement::Returned,
                            result,
                            ..
                        }
                        | Fact::HostToolResultRecorded {
                            tool,
                            is_error: false,
                            result,
                            ..
                        } => {
                            if let Some(tool_name) =
                                direct_dispatch_calls.get(&(tool.attempt, tool.call.clone()))
                                && self
                                    .dispatch_succeeded_from_ref(view.run, tool_name, result)
                                    .await
                            {
                                async_dispatched = true;
                                scheduled_task_changed |= tool_name == "ScheduledTask";
                            }
                        }
                        Fact::OperationObserved { tool, reply }
                            if recorded_settlement(reply) == Some(ToolSettlement::Returned) =>
                        {
                            if let Some(tool_name) =
                                direct_dispatch_calls.get(&(tool.attempt, tool.call.clone()))
                                && self
                                    .dispatch_succeeded_from_reply(view.run, tool_name, reply)
                                    .await
                            {
                                async_dispatched = true;
                                scheduled_task_changed |= tool_name == "ScheduledTask";
                            }
                        }
                        Fact::LocalToolReturned {
                            tool,
                            is_error: true,
                            result,
                            ..
                        }
                        | Fact::ToolResultAccepted {
                            tool,
                            outcome: AcceptedResult::Failed,
                            result,
                        } if sleep_calls.contains(&(tool.attempt, tool.call.clone())) => {
                            if let Ok(bytes) = self.durable.content(view.run, result.clone()).await
                                && String::from_utf8_lossy(&bytes).contains(COMMITMENT_NUDGE_PREFIX)
                            {
                                return Ok(None);
                            }
                        }
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Prepared { key, descriptor },
                        } => {
                            if let Ok(stored) = self
                                .run_content::<StoredExternalEffectDescriptor>(view.run, descriptor)
                                .await
                                && stored.name == SLEEP
                            {
                                external_sleep_effects.insert(*key);
                            }
                        }
                        Fact::ExternalEffect {
                            event: ExternalEffectEvent::Returned { key, output, .. },
                        } => {
                            if external_sleep_effects.contains(key)
                                && let Ok(bytes) =
                                    self.durable.content(view.run, output.clone()).await
                                && String::from_utf8_lossy(&bytes).contains(COMMITMENT_NUDGE_PREFIX)
                            {
                                return Ok(None);
                            }
                        }
                        Fact::Cell {
                            event:
                                CellEvent::ChildPrepared {
                                    cell,
                                    operation,
                                    name,
                                    input,
                                    ..
                                },
                        } => {
                            let dispatch = if name == "ScheduledTask" {
                                let parsed = self.run_content::<Value>(view.run, input).await.ok();
                                is_async_dispatch_call(name, parsed.as_ref())
                            } else {
                                is_async_dispatch_call(name, None)
                            };
                            if dispatch {
                                cell_dispatch_calls.insert((*cell, *operation), name.clone());
                            }
                        }
                        Fact::Cell {
                            event:
                                CellEvent::LocalChildReturned {
                                    cell,
                                    operation,
                                    is_error: false,
                                    settlement: ToolSettlement::Returned,
                                    result,
                                    ..
                                }
                                | CellEvent::ChildResultRecorded {
                                    cell,
                                    operation,
                                    is_error: false,
                                    result,
                                    ..
                                },
                        } => {
                            if let Some(tool_name) = cell_dispatch_calls.get(&(*cell, *operation))
                                && self
                                    .dispatch_succeeded_from_ref(view.run, tool_name, result)
                                    .await
                            {
                                async_dispatched = true;
                                scheduled_task_changed |= tool_name == "ScheduledTask";
                            }
                        }
                        Fact::Cell {
                            event:
                                CellEvent::ChildObserved {
                                    cell,
                                    operation,
                                    reply,
                                },
                        } if recorded_settlement(reply) == Some(ToolSettlement::Returned) => {
                            if let Some(tool_name) = cell_dispatch_calls.get(&(*cell, *operation))
                                && self
                                    .dispatch_succeeded_from_reply(view.run, tool_name, reply)
                                    .await
                            {
                                async_dispatched = true;
                                scheduled_task_changed |= tool_name == "ScheduledTask";
                            }
                        }
                        _ => {}
                    }
                }
                if page.len() < 512 {
                    break;
                }
            }

            if let Ok(RunInput::Message {
                content,
                source_messages,
                ..
            }) = self
                .run_content::<RunInput>(view.run, &view.spec.input)
                .await
            {
                if !source_messages.is_empty() {
                    for source in &source_messages {
                        if let Some(text) = decisions::turn_input_text(&source.message.content) {
                            user_parts.push(text);
                        }
                    }
                } else if let Some(text) = decisions::turn_input_text(&content) {
                    user_parts.push(text);
                }
            }
            if let Ok(requests) = self.durable.step_requests(view.run).await {
                for request_ref in requests {
                    if let Ok(request) = self
                        .run_content::<RequestSpec>(view.run, &request_ref)
                        .await
                    {
                        for steering_ref in &request.steering {
                            if let Ok(source) = self
                                .run_content::<RootSourceMessage>(view.run, steering_ref)
                                .await
                                && let Some(text) =
                                    decisions::turn_input_text(&source.message.content)
                            {
                                user_parts.push(text);
                            }
                        }
                    }
                }
            }
            if let Ok(descriptors) = self.durable.external_steering_descriptors(view.run).await {
                for descriptor in descriptors {
                    if let Ok(spec) = self
                        .run_content::<ExternalSteeringSpec>(view.run, &descriptor)
                        .await
                    {
                        for entry in &spec.sources {
                            if let Ok(source) = self
                                .run_content::<RootSourceMessage>(view.run, &entry.source)
                                .await
                                && let Some(text) =
                                    decisions::turn_input_text(&source.message.content)
                            {
                                user_parts.push(text);
                            }
                        }
                    }
                }
            }
        }

        Ok(Some(BakaTurnCommitmentSnapshot {
            user_message: user_parts.join("\n\n"),
            sandbox_floor,
            async_dispatched,
            scheduled_task_changed,
            scheduled_trigger,
        }))
    }

    /// Only steering committed for a Run whose active delivery consumes mid-turn steering
    /// can reach it before the current Turn ends.
    async fn has_steering_for(&self, context: &ToolCallContext) -> Result<bool, String> {
        if context.execution.is_automation() {
            return Ok(false);
        }
        let queue = self
            .durable
            .queue()
            .steering(
                context.execution.session_id.clone(),
                context.execution.run_id,
            )
            .await
            .map_err(|error| error.to_string())?;
        if queue.entries.is_empty() {
            return Ok(false);
        }
        let view = self
            .durable
            .frontier(context.execution.run_id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(matches!(
            self.active_delivery(&view).await?,
            crate::executor::ActiveDelivery::Steer
        ))
    }
    pub(super) async fn check_baka_invocation(
        &self,
        context: &ToolCallContext,
    ) -> Result<(), String> {
        let execution = &context.execution;
        if self.settings.baka {
            self.baka.load().await.map_err(|error| error.to_string())?;
        }
        if !self.settings.baka
            || !self.baka.is(&execution.session_id)
            || self.session(&execution.session_id).await?.archived
        {
            return Err("baka_unavailable".into());
        }
        if execution.is_automation() {
            self.tool_store(context)?;
            return Ok(());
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
            return Err("baka_invocation_closed".into());
        }
        Ok(())
    }
    async fn active_baka_session(
        &self,
        registered: Option<&str>,
    ) -> Result<Option<String>, String> {
        let Some(id) = registered else {
            return Ok(None);
        };
        match self.session(id).await {
            Ok(session) => Ok((!session.archived).then_some(session.id)),
            Err(error) if error == "agent_session_unavailable" => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The registered Baka and its ordinary Session publish with the original receipt.
    pub async fn open_baka(
        self: &Arc<Self>,
        input: BakaOpen,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<BakaOpened>, String> {
        if !self.settings.baka {
            return Ok(NativeMutation::Returned(BakaOpened::Rejected {
                reason: BakaRejection::Disabled,
            }));
        }
        let guard = Arc::new(self.baka.creation.clone().lock_owned().await);
        let (revision, record) = self
            .baka
            .read::<Record>(RECORD_KEY)
            .await
            .map_err(|error| error.to_string())?;
        let registered = record.map(|record| record.session_id);
        self.baka.observe(Registration {
            revision,
            session: registered.clone(),
        });
        if let Some(session_id) = self.active_baka_session(registered.as_deref()).await? {
            return Ok(NativeMutation::Returned(BakaOpened::Opened {
                session_id,
                created: false,
            }));
        }
        let _ = input.workspace;
        let Some(workspace) = self.default_baka_workspace().await? else {
            return Ok(NativeMutation::Returned(BakaOpened::Rejected {
                reason: BakaRejection::NoWorkspace,
            }));
        };
        let mine = self.operation_id(operation);
        let marker_key = former_key(&mine);
        let marker = self
            .baka
            .storage
            .read(marker_key.clone())
            .await
            .map_err(|error| error.to_string())?
            .map(|record| record.revision);
        let mut mutations = vec![
            Baka::mutation(RECORD_KEY.into(), revision, &Record { session_id: mine })
                .map_err(|error| error.to_string())?,
            Mutation {
                key: marker_key,
                expected_revision: marker,
                data: Data::Present(serde_json::json!({})),
            },
        ];
        if let Some(previous) = registered {
            let key = former_key(&previous);
            let (rev, _) = self
                .baka
                .read::<serde::de::IgnoredAny>(&key)
                .await
                .map_err(|e| e.to_string())?;
            mutations.push(
                Baka::mutation(key, rev, &serde_json::json!({"replacedAt":now()}))
                    .map_err(|e| e.to_string())?,
            );
        }
        let create = Create {
            baka_work_mode: None,
            home_room: None,
            guest_agent: false,
            layout: None,
            host_capabilities: Default::default(),
            incognito: false,
            kind: SessionKind::Agent,
            role: None,
            role_location: None,
            backend: None,
            automatic_title: false,
            tools: None,
            system_prompt: None,
            title: input.title.unwrap_or_else(|| "Baka".into()),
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
                        creation::Purpose::Baka { guard, mutations },
                    )
                    .await
                    .map(creation::PreparedCreation::into_baka)
            })
        })
        .await
    }
    /// The Host's default workspace directory for the Baka: always the user's home directory,
    /// without falling back to filesystem roots.
    async fn default_baka_workspace(&self) -> Result<Option<WorkspaceSelection>, String> {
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
    /// The Baka uses the available coordination tools within its Session's explicit
    /// ceiling. Admitted work retains the authority captured for it.
    pub(super) fn admitted_tools(
        &self,
        session: &str,
        configured: &Option<Vec<String>>,
    ) -> Option<Vec<String>> {
        let selected = if self.settings.baka && self.baka.is(session) {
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
    /// Whether a non-Baka session carries inherited Baka history (`SendUser` / `sleep`):
    /// either it is a restored former Baka itself, or any ancestor along its bounded
    /// lineage chain (fork-of-fork / revision) is or was a Baka.
    pub(super) async fn inherits_baka_history(&self, session: &str) -> Result<bool, String> {
        const MAX_LINEAGE_HOPS: usize = 32;
        if self.has_baka_history(session).await? {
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
            if self.has_baka_history(&next).await? {
                return Ok(true);
            }
            current = next;
        }
        Ok(false)
    }

    async fn desktop_overlay(
        &self,
        session: &str,
        request: ShowOnDesktop,
    ) -> Result<DesktopOverlayState, String> {
        let stage = matches!(request.target, ShowTarget::Stage { .. });
        let target = match request.target {
            ShowTarget::Session { session_id } => {
                self.canonical_catalog()?
                    .record(&session_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .filter(|record| !record.is_room && !record.metadata.archived)
                    .ok_or("agent_session_unavailable")?;
                DesktopTarget::Session { session_id }
            }
            ShowTarget::Message { message_id, index } | ShowTarget::Stage { message_id, index } => {
                let call = self
                    .baka
                    .read::<Call>(&call_key(session, message_id.trim()))
                    .await
                    .map_err(|error| error.to_string())?
                    .1
                    .filter(|call| u64::from(index) < call.count)
                    .ok_or("baka_message_unavailable")?;
                let sequence = call.first + u64::from(index);
                let session_id = session.to_owned();
                if stage {
                    DesktopTarget::Stage {
                        session_id,
                        sequence,
                    }
                } else {
                    DesktopTarget::Message {
                        session_id,
                        sequence,
                    }
                }
            }
        };
        Ok(DesktopOverlayState::Shown {
            target,
            attention: request.attention,
            placement: request.placement,
        })
    }

    pub fn desktop_moves(&self) -> tokio::sync::watch::Receiver<(u64, DesktopMove)> {
        self.baka.moves.subscribe()
    }

    pub fn desktop_overlay_changes(&self) -> tokio::sync::watch::Receiver<DesktopOverlayState> {
        self.baka.desktop.subscribe()
    }

    pub fn baka_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.baka.changed.subscribe()
    }
    pub async fn mark_baka_read(&self, input: BakaMarkRead) -> Result<BakaOutbox, String> {
        if !self.owns(&input.session_id) || !self.baka.is_or_was(&input.session_id).await? {
            return Err("baka_session_unavailable".into());
        }
        let head = self
            .baka
            .read::<Head>(&head_key(&input.session_id))
            .await
            .map_err(|error| error.to_string())?
            .1
            .unwrap_or_default()
            .through;
        if input.through > head {
            return Err("baka_read_beyond_head".into());
        }
        self.baka
            .mark_read(&input.session_id, input.through)
            .await
            .map_err(|error| error.to_string())?;
        self.baka_outbox(&BakaOutboxRead {
            call_id: None,
            session_id: Some(input.session_id),
            after: 0,
            before: None,
            tail: false,
            limit: 0,
        })
        .await
    }
    pub(crate) async fn is_baka_session(&self, session: &str) -> Result<bool, String> {
        if !self.settings.baka {
            return Ok(false);
        }
        self.baka.load().await.map_err(|error| error.to_string())?;
        Ok(self.baka.is(session))
    }
    pub(crate) async fn has_baka_history(&self, session: &str) -> Result<bool, String> {
        self.baka.is_or_was(session).await
    }
    /// Returns `Some(send_user_turns)` when `session` reads as Baka Chat (active Baka or
    /// archived former Baka), or `None` for ordinary sessions and restored former Bakas.
    pub(crate) async fn baka_chat_send_user_turns(
        &self,
        session: &str,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<Option<maka_agent_state::session_history::source_tree::SortedTurnIds>, String> {
        self.baka.load().await.map_err(|error| error.to_string())?;
        if !self.baka.is(session) {
            if !self.baka.is_or_was(session).await? {
                return Ok(None);
            }
            if !self.session(session).await?.archived {
                return Ok(None);
            }
        }
        let labels = self.baka.landmark_labels(session, stop).await?;
        Ok(Some(
            maka_agent_state::session_history::source_tree::SortedTurnIds::from_vec(
                labels.into_keys().collect(),
            ),
        ))
    }

    /// Sanitized `SendUser` previews (<= 96 bytes) keyed by `turn_id` for sessions that
    /// render in Baka view: the active Baka or an archived former Baka. Ordinary sessions
    /// and restored former Bakas return empty without scanning the outbox or calling `load()`.
    pub(crate) async fn baka_turn_landmark_labels(
        &self,
        session: &str,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<HashMap<String, String>, String> {
        if stop.is_cancelled() {
            return Err("baka landmark scan cancelled".into());
        }
        if !self.baka.is(session) {
            if !self.baka.is_or_was(session).await? {
                return Ok(HashMap::new());
            }
            if !self.session(session).await?.archived {
                return Ok(HashMap::new());
            }
        }
        self.baka.landmark_labels(session, stop).await
    }

    pub async fn baka_outbox(&self, input: &BakaOutboxRead) -> Result<BakaOutbox, String> {
        if (input.after > 0 && (input.before.is_some() || input.tail))
            || (input.tail && input.before.is_some())
        {
            return Err("bakaOutbox accepts only one of after, before, or tail".into());
        }
        self.baka.load().await.map_err(|error| error.to_string())?;
        let session_id = self.baka.session();
        let target = input.session_id.clone().or_else(|| session_id.clone());
        let is_baka = match &target {
            Some(session) => self.baka.is_or_was(session).await?,
            None => false,
        };
        if let Some(session) = target.as_deref().filter(|_| is_baka) {
            let _ = self.sweep_expired_baka_choices_for_session(session).await?;
        }
        let limit = (input.limit as usize).min(PAGE);
        let (head, messages, next_after, next_before) = match target.as_ref().filter(|_| is_baka) {
            Some(session) if input.call_id.is_some() => {
                let (head, _, _) = self
                    .baka
                    .page(session, 0, 0)
                    .await
                    .map_err(|e| e.to_string())?;
                (head, Vec::new(), None, None)
            }
            Some(session) if input.tail || input.before.is_some() => {
                let (head, messages, next_before) = self
                    .baka
                    .page_before(session, input.before, limit)
                    .await
                    .map_err(|error| error.to_string())?;
                (head, messages, None, next_before)
            }
            Some(session) => {
                let (head, messages, more) = self
                    .baka
                    .page(session, input.after, limit)
                    .await
                    .map_err(|error| error.to_string())?;
                let next_after = more
                    .then(|| messages.last().map(|message| message.sequence))
                    .flatten();
                (head, messages, next_after, None)
            }
            None => (Head::default(), vec![], None, None),
        };
        let through = head.through;
        let (read_through, preview) = match target.as_ref().filter(|_| is_baka) {
            Some(session) => {
                let read = self
                    .baka
                    .read::<Head>(&read_key(session))
                    .await
                    .map_err(|error| error.to_string())?
                    .1
                    .unwrap_or_default()
                    .through
                    .min(through);
                let latest = self
                    .baka
                    .read::<BakaMessage>(&message_key(session, through))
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
        let first_unread_worker_sequence = if let Some(session) = target.as_deref()
            && read_through < through
        {
            let prefix = format!("outbox/{session}/worker/");
            self.baka
                .storage
                .live_scan(Scan {
                    after: Some(format!("{prefix}{read_through:020}")),
                    prefix,
                })
                .await
                .map_err(|e| e.to_string())?
                .entries
                .first()
                .and_then(|entry| entry.record.data.value()?.as_u64())
                .filter(|seq| *seq <= through)
        } else {
            None
        };
        let choice_resolutions = if !head.choice_resolutions.is_empty() {
            head.choice_resolutions
        } else {
            head.choice_resolution.clone().into_iter().collect()
        };
        let open_choices = match target.as_deref() {
            Some(session) => self
                .baka
                .open_choices(session)
                .await
                .map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        let active_session_id = if self.settings.baka && input.session_id.is_none() {
            self.active_baka_session(session_id.as_deref()).await?
        } else {
            None
        };
        let call_revision = self
            .baka
            .call_revision
            .load(std::sync::atomic::Ordering::Acquire);
        let (calls, utterances) = match (target.filter(|_| is_baka && limit > 0), input.call_id) {
            (Some(session), Some(run)) => (
                Vec::new(),
                self.durable
                    .call_page(
                        self.run_owner(),
                        session,
                        run,
                        input.after,
                        input.limit.min(100),
                    )
                    .await
                    .map_err(|e| e.to_string())?,
            ),
            (Some(session), None) if input.tail => (
                self.durable
                    .call_summaries(self.run_owner(), session)
                    .await
                    .map_err(|e| e.to_string())?,
                Vec::new(),
            ),
            _ => (Vec::new(), Vec::new()),
        };
        Ok(BakaOutbox {
            calls,
            utterances,
            call_revision,
            enabled: self.settings.baka,
            session_id,
            active_session_id,
            is_baka,
            read_through,
            first_unread_worker_sequence,
            preview,
            through,
            discovery_link: head.discovery_link,
            choice_resolution: head.choice_resolution,
            choice_resolutions,
            open_choices,
            messages,
            next_after,
            next_before,
        })
    }
}

fn handoff_label(handoff: &BakaHandoff) -> &str {
    handoff
        .title
        .as_deref()
        .or(handoff.summary.as_deref())
        .unwrap_or(&handoff.session_id)
}

pub(super) fn preview_message(message: &BakaMessage) -> String {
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
    if let Some(handoff) = &message.handoff {
        return preview(handoff_label(handoff));
    }
    match message.attachments.as_slice() {
        [] => String::new(),
        [only] => preview(&format!("[{}]", only.name)),
        [first, rest @ ..] => preview(&format!("[{} +{}]", first.name, rest.len())),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BakaLandmarkAttachment {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BakaLandmarkChoice {
    prompt: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BakaLandmarkEntry {
    #[serde(default)]
    sequence: u64,
    text: String,
    #[serde(default)]
    attachments: Vec<BakaLandmarkAttachment>,
    #[serde(default)]
    choices: Option<BakaLandmarkChoice>,
    handoff: Option<BakaHandoff>,
    #[serde(default)]
    turn_id: Option<String>,
}

fn landmark_preview_fields(
    text: &str,
    card_label: Option<&str>,
    attachments: &[BakaLandmarkAttachment],
) -> String {
    let mut summary = preview(text);
    if summary.is_empty()
        && let Some(prompt) = card_label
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
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(160)
        .collect()
}

fn baka_modality_fact(
    language: Language,
    modalities: Option<maka_agent_facts::configuration::InputModalities>,
) -> Option<String> {
    use maka_agent_facts::i18n::baka as baka_i18n;

    let m = modalities?;
    let list_sep = baka_i18n::list_separator(language);
    let mut supported = Vec::new();
    let mut unsupported = Vec::new();
    for (ok, label) in [
        (m.image, baka_i18n::modality_image(language)),
        (m.audio, baka_i18n::modality_audio(language)),
        (m.video, baka_i18n::modality_video(language)),
        (m.pdf, "PDF"),
    ] {
        if ok {
            supported.push(label);
        } else {
            unsupported.push(label);
        }
    }
    if unsupported.is_empty() {
        None
    } else if supported.is_empty() {
        Some(baka_i18n::prompt_modality_text_only(language).to_owned())
    } else {
        Some(baka_i18n::prompt_modality_partial(
            language,
            &supported.join(list_sep),
            &unsupported.join(list_sep),
        ))
    }
}

pub(super) fn ordinary_prompt(
    language: Language,
    settings: &Configuration,
    allowed_tools: Option<&[String]>,
    inherited_baka_history: bool,
) -> String {
    use maka_agent_facts::i18n::assistant;

    let mut text = String::new();
    if settings.assistant.is_some() {
        text.push_str(assistant::main_prompt(language));
        let has =
            |name: &str| allowed_tools.is_none_or(|tools| tools.iter().any(|tool| tool == name));
        if settings.scheduled_tasks && has("ScheduledTask") {
            text.push('\n');
            text.push_str(assistant::scheduled_task(language));
        }
        match (has("Recall"), has("NoteRead")) {
            (true, true) => {
                text.push('\n');
                text.push_str(assistant::compaction_recall_both(language));
            }
            (true, false) => {
                text.push('\n');
                text.push_str(assistant::compaction_recall_only(language));
            }
            (false, true) => {
                text.push('\n');
                text.push_str(assistant::compaction_note_read_only(language));
            }
            (false, false) => {}
        }
    }
    if inherited_baka_history {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str("Earlier turns in this conversation came from a Baka session that used SendUser and sleep. This session is an ordinary conversation: reply directly to the user in plain text and do not call SendUser or sleep.");
    }
    text
}

pub(super) fn baka_prompt(
    language: Language,
    held: &[String],
    modalities: Option<maka_agent_facts::configuration::InputModalities>,
) -> String {
    use maka_agent_facts::i18n::baka as baka_i18n;

    let has = |name: &str| held.iter().any(|held| held == name);
    let can_send = has("SessionSend");
    let room = if can_send {
        baka_i18n::room_reply(language)
    } else {
        ""
    };
    let mut text = baka_i18n::prompt_identity(language).to_owned();
    text.push_str("\n\n");
    text.push_str(&baka_i18n::prompt_runtime(language, room));
    text.push('\n');
    if can_send && has("SessionCreate") {
        text.push_str(match language {
            Language::ZH_CN => concat!(
                "单个独立事项用 SessionCreate 创建一个 worker，自动形成 1:1 任务。用 SessionManage 更新对话标题。对话和任务标题要简短自然，按用户所用语言浓缩成几个词的短语。细节放在对话、选择卡或预览里。遇到阻塞或需要决策时，直接写出要做的事，例如「确认发布方案」。\n",
                "为同一目标派出两个及以上 worker 时，无论并行还是接力，都要立即用 GroupWork 合并为一项任务。写清 title，传入完整的 memberSessionIds。后续用返回的 id 更新，每次都传全部成员和仍有效的 choiceIds。\n",
                "需要你复核的结果，确认后再用 SendUser 汇报。Host 已直接投递的结果无需重复发送，除非用户要求汇总。需要用户决策或确认时，用 SendUser 的 messages[].choices 发选择卡，再用 GroupWork 把卡片 id 绑定到对应任务的 choiceIds。选择卡会自动提醒用户。只有卡片之外还需要用户处理的事才设 blocked，解决后清除。处理完 worker 的结果且没有待办时，任务自动完成。\n",
                "用户要直聊 Agent 或亲自接手时，带上背景用 SessionCreate(workMode:\"direct\") 创建对话，同一轮用 SendUser 的 messages[].handoff 递交对话卡片，跨机时带上 rootId 和 sessionId，停止转发。\n"
            ),
            Language::ZH_TW | Language::ZH_HK => concat!(
                "單一獨立事項用 SessionCreate 建立一個 worker，自動形成 1:1 任務。用 SessionManage 更新對話標題。對話和任務標題要簡短自然，依使用者所用的語言濃縮成幾個詞的短語。細節放在對話、選擇卡或預覽裡。遇到阻礙或需要決策時，直接寫出要做的事，例如「確認發布方案」。\n",
                "為同一目標派出兩個以上的 worker 時，無論平行還是接力，都要立即用 GroupWork 合併為一項任務。寫清 title，傳入完整的 memberSessionIds。後續用回傳的 id 更新，每次都傳入全部成員和仍有效的 choiceIds。\n",
                "需要你複核的結果，確認後再用 SendUser 回報。Host 已直接投遞的結果無需重複傳送，除非使用者要求彙整。需要使用者決策或確認時，用 SendUser 的 messages[].choices 發送選擇卡，再用 GroupWork 把卡片 id 綁定到對應任務的 choiceIds。選擇卡會自動提醒使用者。只有卡片之外還需要使用者處理的事才設 blocked，解決後清除。處理完 worker 的結果且沒有待辦時，任務自動完成。\n",
                "使用者要直聊 Agent 或親自接手時，帶上背景用 SessionCreate(workMode:\"direct\") 建立對話，同一輪用 SendUser 的 messages[].handoff 遞交對話卡片，跨機時帶上 rootId 和 sessionId，停止轉發。\n"
            ),
            _ => concat!(
                "For an independent piece of work, create one worker with SessionCreate. This automatically creates a 1:1 task. Use SessionManage to keep the conversation title current. Keep conversation and task titles short and natural, using a concise phrase of a few words in the user's language. Keep details in the conversation, choice card or preview. When blocked or awaiting a decision, name the action directly, such as \"Confirm deployment plan\".\n",
                "As soon as two or more workers share a goal, group them into one task with GroupWork, whether they work in parallel or in sequence. Supply the title and the full memberSessionIds list. Reuse the returned id for updates, always including all members and all relevant open choiceIds.\n",
                "Use SendUser to report results that require your review once you have verified them. Do not repeat answers already delivered by the Host unless the user requests a summary. When the user needs to decide or confirm, send a card via SendUser messages[].choices, then link its id to the task via GroupWork choiceIds. Open cards already alert the user. Set blocked only for a separate blocker requiring user action and clear it when resolved. Tasks finish automatically once you handle the worker results and no action remains.\n",
                "For direct chat or takeover, include context in SessionCreate(workMode:\"direct\"). In the same turn, send its sessionId via SendUser messages[].handoff, include rootId for another machine, and stop relaying.\n"
            ),
        });
        text.push_str(baka_i18n::prompt_delegation(language));
    } else {
        text.push_str(baka_i18n::prompt_no_delegation(language));
    }
    if let Some(fact) = baka_modality_fact(language, modalities) {
        text.push('\n');
        text.push_str(&fact);
    }

    let notes = ["NoteSearch", "NoteRead", "NotePatch"].into_iter().all(has);
    if notes {
        let recall = if has("Recall") {
            baka_i18n::prompt_recall(language)
        } else {
            ""
        };
        text.push_str("\n\n");
        text.push_str(&baka_i18n::prompt_notes(language, recall));
    }
    if has("ScheduledTask") {
        text.push_str(if notes { "\n" } else { "\n\n" });
        text.push_str(baka_i18n::prompt_scheduled_task(language));
    }
    if has(GET_RUNTIME_SNAPSHOT) {
        text.push_str(if notes || has("ScheduledTask") {
            "\n"
        } else {
            "\n\n"
        });
        text.push_str(baka_i18n::prompt_runtime_snapshot(language));
    }
    text
}

fn send_user_fingerprint(
    messages: &[SendUserMessage],
    normalized_choices: &[Option<choices::NormalizedChoiceInput>],
    discovery: &Option<DiscoveryDecision>,
) -> Result<String, serde_json::Error> {
    let has_reply_targets = messages.iter().any(|m| m.reply_to_message_id.is_some());
    let has_choices = normalized_choices.iter().any(Option::is_some);
    let has_attachments = messages.iter().any(|m| !m.attachments.is_empty());
    let has_handoffs = messages.iter().any(|m| m.handoff.is_some());
    let bytes = if has_reply_targets || has_handoffs {
        let canonical: Vec<_> = messages
            .iter()
            .zip(normalized_choices.iter())
            .map(|(m, c)| {
                (
                    m.text.as_str(),
                    m.attachments.as_slice(),
                    c.as_ref(),
                    (), // Fixed null slot in the persisted reply wire hash.
                    m.reply_to_message_id.as_deref(),
                )
            })
            .collect();
        if has_handoffs {
            let handoffs: Vec<_> = messages.iter().map(|m| m.handoff.as_ref()).collect();
            serde_json::to_vec(&(&canonical, discovery, handoffs))?
        } else {
            serde_json::to_vec(&(&canonical, discovery))?
        }
    } else if has_choices {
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
pub(super) fn prompt_settings() -> Configuration {
    serde_json::from_value(serde_json::json!({
        "assistant": {},
        "scheduledTasks": true,
        "permissions": {"access": "read_only", "requestPermissions": false},
        "tools": []
    }))
    .unwrap()
}

#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
pub(in crate::owner) mod realtime_desktop;

#[cfg(test)]
pub(super) mod prompt_tests {
    use super::*;
    use maka_agent_facts::i18n::baka as baka_i18n;

    fn held(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn periodic_schedule_cue_requires_explicit_cadence() {
        for text in [
            "帮我每半小时检查下 maka 的代码提交",
            "每30分钟检查一次",
            "帮我每 30 分钟检查一次提交",
            "每 2 小时同步一下",
            "每隔两小时同步一下",
            "Check the deployment every 30 minutes",
            "Check every 30 seconds",
            "Check the repository every Monday",
            "Run the report every weekday",
            "Send a daily report",
            "Please keep this periodic",
        ] {
            assert!(has_periodic_schedule_cue(text), "expected cue in {text:?}");
        }
        for text in [
            "fix every warning",
            "ScheduledTask bug",
            "cancel ScheduledTask",
            "pause ScheduledTask",
            "今天看下每个 PR",
            "帮我查一下这次构建失败的原因",
            "Everyone should check this PR",
        ] {
            assert!(
                !has_periodic_schedule_cue(text),
                "unexpected cue in {text:?}"
            );
        }
    }

    #[test]
    fn baka_prompt_matches_held_tools_in_every_language() {
        let settings = prompt_settings();
        let full = held(&[
            "SessionCreate",
            "SessionSend",
            "NoteSearch",
            "NoteRead",
            "NotePatch",
            "Recall",
            "ScheduledTask",
            "ModelList",
            "VideoView",
            DISMISS_CHOICE,
            "DiscoveryMemory",
            settings_tools::GET,
            super::super::quick_tools_tools::GET,
        ]);
        for language in Language::all() {
            let prompt = baka_prompt(language, &full, None);
            let minimal = baka_prompt(language, &[], None);
            for name in ["Baka", "Maka", SEND_USER, SLEEP, "reply"] {
                assert!(
                    prompt.contains(name) && minimal.contains(name),
                    "{language:?}: {name}"
                );
            }
            for name in [
                "SessionSend",
                "NoteSearch",
                "NoteRead",
                "NotePatch",
                "Recall",
                "ScheduledTask",
                "Shell",
            ] {
                assert!(prompt.contains(name), "{language:?}: {name}\n{prompt}");
                assert!(!minimal.contains(name), "{language:?}: {name}\n{minimal}");
            }
            for name in [
                "ModelList",
                "VideoView",
                "DismissChoice",
                "SettingsGet",
                "QuickToolsSettingsGet",
                "DiscoveryMemory",
                "Settings → Channels",
            ] {
                assert!(!prompt.contains(name), "{prompt}");
            }
            let ordinary = ordinary_prompt(language, &settings, None, false);
            assert_eq!(
                ordinary_prompt(language, &settings, Some(&full), false),
                ordinary
            );
            let restricted = ordinary_prompt(language, &settings, Some(&held(&["Read"])), false);
            assert!(
                ordinary.contains("Maka") && ordinary.contains("ScheduledTask"),
                "{ordinary}"
            );
            assert!(
                restricted.contains("Maka")
                    && !restricted.contains("ScheduledTask")
                    && !restricted.contains("Recall")
                    && !restricted.contains("NoteRead"),
                "{restricted}"
            );
            let recall_only = ordinary_prompt(language, &settings, Some(&held(&["Recall"])), false);
            assert!(
                recall_only.contains("Recall") && !recall_only.contains("NoteRead"),
                "{language:?}: {recall_only}"
            );
            let note_only = ordinary_prompt(language, &settings, Some(&held(&["NoteRead"])), false);
            assert!(
                note_only.contains("NoteRead")
                    && !note_only.contains("NoteSearch")
                    && !note_only.contains("Recall"),
                "{language:?}: {note_only}"
            );
            assert!(
                ordinary.contains("Recall")
                    && ordinary.contains("NoteRead")
                    && ordinary.contains("tools.Recall")
                    && ordinary.contains("tools.NoteRead"),
                "{language:?}: {ordinary}"
            );
            assert!(
                prompt.contains("note://..."),
                "{language:?}: baka prompt should guide note:// delegation
{prompt}"
            );
            for name in [
                "Baka",
                "SendUser",
                "github.com",
                "maka://",
                "tool_search",
                "ALL_TOOLS",
                "token",
            ] {
                assert!(!ordinary.contains(name), "{ordinary}");
            }
        }
    }

    #[test]
    fn room_replies_and_delegation_require_different_grants() {
        let create = baka_prompt(Language::ZH_CN, &held(&["SessionCreate"]), None);
        assert!(create.contains("其余输出都是内部过程。当前无事可做时"));
        assert!(!create.contains("SessionSend"));
        let send = baka_prompt(Language::ZH_CN, &held(&["SessionSend"]), None);
        assert!(
            send.contains(
                "；群组里的交流通过 SessionSend 回复，不要用 SendUser 或 sleep 的 reply。"
            )
        );
        for prompt in [create, send] {
            assert!(prompt.contains("当前也无法委派"));
            assert!(!prompt.contains("worker"));
        }
        let both = baka_prompt(
            Language::ZH_CN,
            &held(&["SessionCreate", "SessionSend"]),
            None,
        );
        assert!(both.contains("委派给 worker 会话并行推进"));
        assert!(!both.contains("当前也无法委派"));
    }

    #[test]
    fn notes_need_the_full_tool_set_and_recall_is_optional() {
        let mut tools = held(&["NoteSearch", "NoteRead", "NotePatch"]);
        let notes = baka_prompt(Language::ZH_CN, &tools, None);
        assert!(notes.contains("背景不明时先查笔记，"));
        assert!(notes.contains("必须先用 NoteRead 或 NoteSearch 核对原始设计文档。"));
        assert!(!notes.contains("Recall"));
        assert!(!notes.contains("ScheduledTask"));
        tools.extend(held(&["Recall", "ScheduledTask"]));
        let full = baka_prompt(Language::ZH_CN, &tools, None);
        let recall_line = baka_i18n::prompt_recall(Language::ZH_CN);
        assert!(
            full.contains(&format!(
                "必须先用 NoteRead 或 NoteSearch 核对原始设计文档。{recall_line}"
            )),
            "{full}"
        );
        assert!(
            full.contains(&format!("{recall_line}\n需要定时提醒")),
            "{full}"
        );
        for index in 0..3 {
            let mut partial = tools.clone();
            partial.remove(index);
            let prompt = baka_prompt(Language::ZH_CN, &partial, None);
            assert!(
                !prompt.contains("个人记忆")
                    && !prompt.contains("个人笔记")
                    && !prompt.contains("Recall")
            );
            assert!(prompt.ends_with(baka_i18n::prompt_scheduled_task(Language::ZH_CN)));
        }
    }

    #[test]
    fn modality_limits_follow_delegation_before_notes() {
        use maka_agent_facts::configuration::InputModalities;

        let tools = held(&[
            "SessionCreate",
            "SessionSend",
            "NoteSearch",
            "NoteRead",
            "NotePatch",
        ]);
        let all = InputModalities {
            image: true,
            audio: true,
            video: true,
            pdf: true,
        };
        let text = InputModalities {
            image: false,
            audio: false,
            video: false,
            pdf: false,
        };
        let image = InputModalities {
            image: true,
            ..text
        };
        let full = baka_prompt(Language::ZH_CN, &tools, Some(all));
        assert!(full.starts_with("你是 Baka，生活在 Maka 中的常驻个人 Agent。"));
        assert!(full.contains("减少转述失真。\n\n个人记忆（ManageMemory）与个人笔记"));
        assert!(!full.contains("当前模型"));
        let partial = baka_prompt(Language::ZH_CN, &tools, Some(image));
        assert!(partial.contains(
            "减少转述失真。\n当前模型原生支持图片，不支持音频、视频、PDF。\n\n个人记忆（ManageMemory）与个人笔记"
        ));
        let text_only = baka_prompt(Language::EN, &[], Some(text));
        assert!(text_only.contains("cannot delegate"));
        assert!(text_only.contains("Your current model accepts text only"));
    }

    #[test]
    fn ordinary_forks_clarify_direct_replies_without_becoming_baka() {
        let mut settings = prompt_settings();
        let ordinary = ordinary_prompt(Language::ZH_CN, &settings, None, false);
        assert!(ordinary.starts_with("你是 Maka，一个 AI Agent。\n在多步骤任务中"));
        assert_eq!(ordinary.lines().count(), 4);
        assert!(ordinary.contains("Recall") && ordinary.contains("NoteRead"));
        let minimal_ordinary =
            ordinary_prompt(Language::ZH_CN, &settings, Some(&held(&["Read"])), false);
        assert_eq!(minimal_ordinary.lines().count(), 2);
        assert!(!minimal_ordinary.contains("Recall") && !minimal_ordinary.contains("NoteRead"));
        let fork = ordinary_prompt(Language::ZH_CN, &settings, None, true);
        assert!(fork.starts_with(&ordinary));
        assert!(!fork.contains("Maka Baka"));
        settings.scheduled_tasks = false;
        let managed = ordinary_prompt(Language::ZH_CN, &settings, None, true);
        assert!(managed.starts_with("你是 Maka"));
        assert!(!managed.contains("ScheduledTask"));
        settings.assistant = None;
        let clarification = ordinary_prompt(Language::ZH_CN, &settings, None, true);
        assert!(clarification.contains(
            "reply directly to the user in plain text and do not call SendUser or sleep"
        ));
        assert!(fork.ends_with(&clarification));
        assert!(managed.ends_with(&clarification));
        assert!(ordinary_prompt(Language::ZH_CN, &settings, None, false).is_empty());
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
            handoff: None,
            reply_to_message_id: None,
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
            handoff: None,
            reply_to_message_id: None,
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
            mode: BakaChoiceMode::Single,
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
            mode: BakaChoiceMode::Single,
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
            handoff: None,
            reply_to_message_id: None,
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
            BakaLandmarkAttachment {
                name: "summary.pdf".into(),
            },
            BakaLandmarkAttachment {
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
    async fn baka_landmarks_respect_archived_vs_restored_former_baka_and_cancellation() {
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
                                    "baka": true,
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
                            "openBaka",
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

        // 1. Open active Baka A.
        let opened_a = mutate("openBaka", json!({ "title": "Baka A" })).await;
        assert_eq!(opened_a["kind"], "opened", "{opened_a}");
        let baka_a = opened_a["sessionId"]
            .as_str()
            .expect("baka A id")
            .to_owned();

        // Derive Baka A's exact RunOwner + storage prefix from the minted session ID.
        let run_owner: RunOwner = serde_json::from_value(json!({
            "deployment": deployment,
            "namespace": [agent_key],
        }))
        .expect("run owner");
        let prefix = baka_a
            .rsplit_once('_')
            .map(|(head, _)| format!("{head}_"))
            .expect("session prefix");
        let baka_helper = Baka::new(root_store.clone(), prefix);

        // Append one human turn and one async session_completion turn to Baka A's history.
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
                let baka_a = baka_a.clone();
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
                        session_id: baka_a,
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
                        work_facts_delta: None,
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

        // Record a visible SendUser outbox entry + Head for t-async (matching Baka::append).
        baka_helper
            .storage
            .batch(vec![
                Mutation {
                    key: message_key(&baka_a, 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 1,
                            message_id: "su-1".into(),
                            index: 0,
                            text: "Async report ready".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 3_010,
                            turn_id: Some("t-async".into()),
                            handoff: None,
                            reply_to_message_id: None,
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(&baka_a),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(Head {
                            through: 1,
                            discovery_link: None,
                            choice_resolution: None,
                            choice_resolutions: Vec::new(),
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit outbox message");

        // Verify pre-cancelled token aborts Baka::landmark_labels immediately.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(
            baka_helper
                .landmark_labels(&baka_a, &cancelled)
                .await
                .is_err(),
            "cancelled landmark_labels scan must abort"
        );

        let through = maka_agent_state::session_history::SessionHistory::new(
            root_store.data_writer().expect("history writer"),
            run_owner.clone(),
            baka_a.clone(),
        )
        .capture()
        .await
        .expect("capture history cut")
        .through_sequence;

        // Active Baka A includes both human turn and async SendUser turn with sanitized preview.
        let active_landmarks = query(
            "historyLandmarks",
            json!({ "sessionId": baka_a, "through": through }),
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

        // End-to-end RPC check: active Baka Chat history folds activity rows instead of downgrading to Conversation.
        let baka_chat_page = query(
            "history",
            json!({
                "sessionId": baka_a,
                "through": through,
                "position": { "kind": "tail" },
                "view": "chat",
                "includeThinking": true
            }),
        )
        .await;
        let baka_chat_chunks = baka_chat_page["chunks"].as_array().expect("chat chunks");
        let async_chunk = baka_chat_chunks
            .iter()
            .find(|c| c["turnId"].as_str() == Some("t-async"))
            .expect("folded t-async chunk");
        assert_eq!(
            async_chunk["work"]["reportedWorker"].as_str(),
            Some("s_worker")
        );

        // End-to-end RPC check: bakaOutbox tail paging returns latest messages and rejects conflicting cursors.
        let tail_outbox = query("bakaOutbox", json!({ "sessionId": baka_a, "tail": true })).await;
        assert_eq!(tail_outbox["messages"][0]["sequence"], 1);
        assert!(tail_outbox.get("nextBefore").is_none());
        let conflict = services
            .request(
                Identity::Remote {
                    request_id: Uuid::new_v4(),
                },
                CancellationToken::new(),
            )
            .expect("request")
            .call(
                "agent",
                0,
                "bakaOutbox".to_string(),
                json!({ "sessionId": baka_a, "after": 1, "tail": true }),
                Attachments::new(),
            )
            .expect("conflict call")
            .await;
        assert!(
            conflict.is_err(),
            "conflicting after + tail must be rejected"
        );

        // 2. Archive Baka A and open replacement Baka B.
        let read_a = query("sessionRead", json!({ "sessionId": baka_a })).await;
        let archived_a = mutate(
            "changeSession",
            json!({
                "sessionId": baka_a,
                "expectedRevision": read_a["session"]["revision"],
                "action": "archive"
            }),
        )
        .await;
        assert_eq!(archived_a["kind"], "changed", "{archived_a}");
        let opened_b = mutate("openBaka", json!({ "title": "Baka B" })).await;
        assert_eq!(opened_b["kind"], "opened", "{opened_b}");
        assert_ne!(opened_b["sessionId"].as_str(), Some(baka_a.as_str()));

        // Archived former Baka A still renders in Baka view and keeps its async landmark.
        let archived_landmarks = query(
            "historyLandmarks",
            json!({ "sessionId": baka_a, "through": through }),
        )
        .await;
        let archived_turns: Vec<&str> = archived_landmarks["landmarks"]
            .as_array()
            .expect("archived landmarks array")
            .iter()
            .filter_map(|item| item["turnId"].as_str())
            .collect();
        assert_eq!(archived_turns, vec!["t-human", "t-async"]);

        // 3. Restore former Baka A back into an ordinary conversation.
        let restored_a = mutate(
            "changeSession",
            json!({
                "sessionId": baka_a,
                "expectedRevision": archived_a["session"]["revision"],
                "action": "restore"
            }),
        )
        .await;
        assert_eq!(restored_a["kind"], "changed", "{restored_a}");

        // Restored former Baka A must use human-only landmark sampling (no old async replies).
        let restored_landmarks = query(
            "historyLandmarks",
            json!({ "sessionId": baka_a, "through": through }),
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
    async fn baka_landmark_cache_hits_at_same_head_folds_deltas_and_resets_on_baka_switch() {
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
        let baka = Baka::new(root_store, "s_cache_".into());
        let stop = CancellationToken::new();

        // Register Baka A as active.
        baka.observe(Registration {
            revision: Some(1),
            session: Some("s_cache_a".into()),
        });

        let head_rev = baka
            .storage
            .batch(vec![
                Mutation {
                    key: message_key("s_cache_a", 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 1,
                            message_id: "m1".into(),
                            index: 0,
                            text: "First report".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 1_000,
                            turn_id: Some("t-1".into()),
                            handoff: None,
                            reply_to_message_id: None,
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
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit message 1")[1]
            .revision;

        // 1. Initial call populates cache (1 scan).
        let first = baka.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(first.get("t-1").map(String::as_str), Some("First report"));
        assert_eq!(baka.landmark_scan_count.load(Ordering::Relaxed), 1);

        // 2. Repeated call at identical Head.through hits cache with 0 additional scans.
        let second = baka.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(second, first);
        assert_eq!(baka.landmark_scan_count.load(Ordering::Relaxed), 1);

        // 3. Append message 2 and advance Head.through to 2; incremental fold preserves t-1 and adds t-2.
        baka.storage
            .batch(vec![
                Mutation {
                    key: message_key("s_cache_a", 2),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 2,
                            message_id: "m2".into(),
                            index: 0,
                            text: "Second report".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 2_000,
                            turn_id: Some("t-2".into()),
                            handoff: None,
                            reply_to_message_id: None,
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
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit message 2");

        let third = baka.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(third.get("t-1").map(String::as_str), Some("First report"));
        assert_eq!(third.get("t-2").map(String::as_str), Some("Second report"));
        assert_eq!(baka.landmark_scan_count.load(Ordering::Relaxed), 2);

        // Repeat at Head.through == 2 -> 0 additional scans.
        let fourth = baka.landmark_labels("s_cache_a", &stop).await.unwrap();
        assert_eq!(fourth, third);
        assert_eq!(baka.landmark_scan_count.load(Ordering::Relaxed), 2);

        // 4. Switching active Baka releases old cache and rebuilds cleanly for Baka B.
        baka.observe(Registration {
            revision: Some(2),
            session: Some("s_cache_b".into()),
        });
        assert!(
            baka.landmark_cache
                .read()
                .expect("baka landmark cache")
                .is_none(),
            "switching Baka must release previous Baka's landmark cache"
        );

        baka.storage
            .batch(vec![
                Mutation {
                    key: message_key("s_cache_b", 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 1,
                            message_id: "mb1".into(),
                            index: 0,
                            text: "Baka B report".into(),
                            attachments: Vec::new(),
                            choices: None,
                            at: 3_000,
                            turn_id: Some("tb-1".into()),
                            handoff: None,
                            reply_to_message_id: None,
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
                        })
                        .unwrap(),
                    ),
                },
            ])
            .await
            .expect("commit baka B message");

        let baka_b_labels = baka.landmark_labels("s_cache_b", &stop).await.unwrap();
        assert_eq!(baka_b_labels.len(), 1);
        assert_eq!(
            baka_b_labels.get("tb-1").map(String::as_str),
            Some("Baka B report")
        );
        assert_eq!(baka.landmark_scan_count.load(Ordering::Relaxed), 3);

        // Baka B repeat hits cache (still 3 total scans).
        let baka_b_cached = baka.landmark_labels("s_cache_b", &stop).await.unwrap();
        assert_eq!(baka_b_cached, baka_b_labels);
        assert_eq!(baka.landmark_scan_count.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn baka_workspace_fixed_to_home_without_project_pollution_or_workspace_change() {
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
                                    "baka": true,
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
                            "openBaka",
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

        // 1. openBaka accepts legacy workspace field for wire compat, but pins Baka to $HOME.
        let opened = mutate(
            "openBaka",
            json!({
                "title": "Baka Home",
                "workspace": { "kind": "directory", "path": other_dir.to_string_lossy() }
            }),
        )
        .await;
        assert_eq!(opened["kind"], "opened", "{opened}");
        let baka_id = opened["sessionId"].as_str().expect("baka id").to_owned();

        let session = query("sessionRead", json!({ "sessionId": baka_id })).await;
        assert_eq!(
            session["session"]["workspacePath"].as_str(),
            Some(expected_home.as_str()),
            "Baka workspace must be pinned to home directory: {session}"
        );
        let observed = query("observe", json!({ "sessionId": baka_id })).await;
        assert!(
            observed["session"]["workspace"]["projectId"].is_null(),
            "Baka workspace must not attach a projectId: {observed}"
        );

        // 2. Opening Baka must not register $HOME into the persisted projects table.
        let projects = query("projects", json!({ "kind": "list", "cursor": null })).await;
        assert_eq!(
            projects["projects"].as_array().map(Vec::len),
            Some(0),
            "Baka creation must not pollute projects table with $HOME: {projects}"
        );

        // 3. Roles for Baka ($HOME) must not duplicate user roles as project scope.
        let roles = query("roles", json!({ "sessionId": baka_id })).await;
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

        // 4. changeSessionWorkspace rejects Baka sessions and leaves workspace untouched.
        let changed = mutate(
            "changeSessionWorkspace",
            json!({
                "sessionId": baka_id,
                "expectedRevision": session["session"]["revision"],
                "path": other_dir.to_string_lossy()
            }),
        )
        .await;
        assert_eq!(changed["kind"], "rejected", "{changed}");
        assert_eq!(changed["reason"], "session_unavailable", "{changed}");
        let after = query("sessionRead", json!({ "sessionId": baka_id })).await;
        assert_eq!(
            after["session"]["workspacePath"].as_str(),
            Some(expected_home.as_str()),
        );

        while !host.retire(false, true, false).await.expect("retire host") {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn temp_baka_store(
        prefix: &str,
    ) -> (tempfile::TempDir, Arc<maka_event_log::RootStore>, Arc<Baka>) {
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
        let store = Arc::new(RootStore::open(root_owner, ROOT_MIGRATIONS).await.unwrap());
        let baka = Arc::new(Baka::new(store.clone(), prefix.into()));
        (dir, store, baka)
    }

    #[test]
    fn dismiss_choice_tool_schema_is_flat_object_without_top_level_combinators() {
        let schema = serde_json::to_value(schemars::schema_for!(choices::DismissChoiceInput))
            .expect("DismissChoice schema");
        assert_eq!(schema.get("type").and_then(Value::as_str), Some("object"));
        for forbidden in ["oneOf", "anyOf", "allOf"] {
            assert!(
                schema.get(forbidden).is_none(),
                "forbidden {forbidden}: {schema}"
            );
        }
        let props = schema["properties"].as_object().expect("properties");
        assert!(
            props.contains_key("id") && props.contains_key("reason"),
            "{schema}"
        );
    }

    #[test]
    fn sleep_reply_validates_input_and_rejects_unknown_fields() {
        let text = |value: &str| SendUserMessage {
            text: value.into(),
            attachments: Vec::new(),
            choices: None,
            handoff: None,
            reply_to_message_id: None,
        };
        let prepared = prepare_baka_reply(" result-1 ".into(), vec![text("Hello")], None, false)
            .expect("valid sleep reply");
        assert_eq!(prepared.message_id, "result-1");
        assert!(prepare_baka_reply("  ".into(), vec![text("Hello")], None, false).is_err());
        assert!(prepare_baka_reply("result-1".into(), Vec::new(), None, false).is_err());
        assert!(prepare_baka_reply("result-1".into(), vec![text("  ")], None, false).is_err());
        let discovery = Some(DiscoveryDecision {
            record: "record-1".into(),
            reason: "test".into(),
        });
        assert!(
            prepare_baka_reply("result-1".into(), vec![text("Hello")], discovery, true).is_err()
        );
        let input: SleepInput = serde_json::from_value(serde_json::json!({
            "reply": {"messageId": "final", "messages": [{"text": "Hello."}]}
        }))
        .expect("sleep reply input");
        assert!(input.reply.is_some() && input.discovery.is_none());
        assert!(
            serde_json::from_value::<SleepInput>(serde_json::json!({
                "reply": {"messageId": "final", "messages": [{"text": "Hello."}], "extra": true}
            }))
            .is_err()
        );
    }

    #[tokio::test]
    async fn baka_tool_contracts_register_expected_nesting_semantics_and_schema() {
        let (_dir, _store, baka) = temp_baka_store("tool_desc_").await;
        let defs = baka.tools();
        for name in TOOLS {
            let tool = defs
                .iter()
                .find(|t| t.definition.name == name)
                .unwrap_or_else(|| panic!("{name} registered"));
            assert!(!tool.definition.description.trim().is_empty(), "{name}");
        }
        let snapshot = defs
            .iter()
            .find(|t| t.definition.name == GET_RUNTIME_SNAPSHOT)
            .expect("GetRuntimeSnapshot registered");
        assert_eq!(snapshot.nesting, ToolNesting::Nestable);
        assert_eq!(snapshot.semantics, ToolSemantics::Parallel);
        let sleep = defs
            .iter()
            .find(|t| t.definition.name == SLEEP)
            .expect("sleep registered");
        assert_eq!(sleep.nesting, ToolNesting::DirectOnly);
        assert_eq!(sleep.semantics, ToolSemantics::FinishTurn);
        assert!(
            sleep.definition.input_schema["properties"]["reply"].is_object()
                && sleep.definition.input_schema["$defs"]["SleepReply"]["properties"]["messageId"]
                    .is_object()
                && sleep.definition.input_schema["$defs"]["SleepReply"]["properties"]["messages"]
                    .is_object(),
            "{}",
            sleep.definition.input_schema
        );
    }

    #[tokio::test]
    async fn open_choices_backfills_legacy_outbox_once_and_reads_o1() {
        let (_dir, _store, baka) = temp_baka_store("legacy_").await;
        let session = "s_legacy";
        let mk_prompt = |id: &str, resolved: bool| BakaChoicePrompt {
            id: id.into(),
            prompt: format!("Prompt {id}"),
            mode: BakaChoiceMode::Single,
            options: vec![BakaChoiceOption {
                id: "ok".into(),
                label: "OK".into(),
                description: None,
            }],
            allow_other: false,
            resolution: resolved.then(|| BakaChoiceResolution {
                utterance_id: None,
                selected_option_ids: vec!["ok".into()],
                selected_labels: vec!["OK".into()],
                note: None,
                resolved_at: 10,
                message_id: None,
                turn_id: None,
                dismissed_by: None,
            }),
        };
        baka.storage
            .batch(vec![
                Mutation {
                    key: message_key(session, 1),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 1,
                            message_id: "m1".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(mk_prompt("closed_old", true)),
                            at: 100,
                            turn_id: Some("t1".into()),
                            handoff: None,
                            reply_to_message_id: None,
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: message_key(session, 2),
                    expected_revision: None,
                    data: Data::Present(
                        serde_json::to_value(BakaMessage {
                            worker_result: None,
                            discovery: None,
                            sequence: 2,
                            message_id: "m2".into(),
                            index: 0,
                            text: String::new(),
                            attachments: Vec::new(),
                            choices: Some(mk_prompt("open_old", false)),
                            at: 101,
                            turn_id: Some("t2".into()),
                            handoff: None,
                            reply_to_message_id: None,
                        })
                        .unwrap(),
                    ),
                },
                Mutation {
                    key: head_key(session),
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
            .expect("seed legacy db");

        let first = baka.open_choices(session).await.expect("backfill");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].sequence, 2);
        assert_eq!(first[0].choices.id, "open_old");
        let persisted = baka
            .read::<OpenChoicesIndex>(&open_choices_key(session))
            .await
            .unwrap()
            .1
            .expect("persisted index");
        assert_eq!(persisted.items, first);
    }

    #[tokio::test]
    async fn send_user_and_sleep_replay_original_choice_receipts_after_dismissal() {
        use super::settings_test_support::{Boundary, Script, mock_ai, tool_call};
        use maka_agent_facts::{
            artifact::ToolReturn, durable::Fact, tool_output::StoredToolResult,
        };
        use serde_json::json;

        let mock = mock_ai(Arc::new(Script::default()), |_, _, n| async move {
            let batch = json!({
                "messageId": "cards",
                "messages": [
                    {"choices": {"id": "deploy", "prompt": "Deploy?", "options": [{"id": "yes", "label": "Yes"}]}},
                    {"text": "Check the logs."},
                    {"choices": {"prompt": "Done?", "options": [{"id": "done", "label": "Done"}]}}
                ]
            });
            match n {
                0 => tool_call("start".into(), SEND_USER, json!({
                    "messageId": "start", "messages": [{"text": "Ready."}]
                })),
                1 => tool_call("send".into(), SEND_USER, batch),
                2 => tool_call("close".into(), DISMISS_CHOICE, json!({"id": "deploy"})),
                3 => tool_call("retry".into(), SLEEP, json!({"reply": batch})),
                _ => tool_call(format!("sleep{n}"), SLEEP, json!({})),
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let session = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &session, "prepare deployment").await;
        fx.wait_done(&session, &sent).await;
        let messages = fx.owner.baka.recent_messages(&session, 10).await.unwrap();
        assert_eq!(messages.len(), 4);
        let first = messages[1].choices.as_ref().unwrap();
        assert_eq!(first.id, "deploy");
        assert!(first.resolution.is_some());
        assert_eq!(messages[3].choices.as_ref().unwrap().id, "D4");

        let run = fx.owner.durable.latest_run(session).await.unwrap().unwrap();
        let mut receipts = Vec::new();
        for entry in fx.owner.durable.history(run, 0, 512).await.unwrap() {
            let Fact::LocalToolReturned { result, .. } = entry.fact else {
                continue;
            };
            let stored: ToolReturn<StoredToolResult> =
                fx.owner.run_content(run, &result).await.unwrap();
            let StoredToolResult::Inline(body) = stored.body else {
                panic!("expected inline receipt");
            };
            receipts.push(*body);
        }
        let [start, send, _, retry] = receipts.as_slice() else {
            panic!("unexpected tool returns: {receipts:?}");
        };
        assert_eq!(
            start.output,
            ToolOutput::Json(json!({"messageId": "start", "count": 1, "duplicate": false}))
        );
        let choices = json!([
            {"choiceId": "deploy", "sequence": 2},
            {"choiceId": "D4", "sequence": 4}
        ]);
        assert_eq!(
            send.output,
            ToolOutput::Json(json!({
                "messageId": "cards", "count": 3, "duplicate": false, "choices": choices
            }))
        );
        assert_eq!(
            retry.output,
            ToolOutput::Json(json!({
                "messageId": "cards", "count": 3, "duplicate": true, "choices": choices, "sleeping": true
            }))
        );
        for receipt in [send, retry] {
            let DurableToolProjection::Text { text } = &receipt.projection else {
                panic!("expected text receipt");
            };
            let (_, cards) = text.split_once("\nchoices=").expect("choice receipt");
            assert_eq!(serde_json::from_str::<Value>(cards).unwrap(), choices);
        }
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn append_rejects_duplicate_open_choice_ids_and_dismiss_allows_reuse() {
        let (_dir, store, baka) = temp_baka_store("dup_").await;
        let writer = store.data_writer().expect("data writer");
        let artifacts = maka_agent_state::artifacts::ArtifactStore::new(writer.clone());
        let session = "s_dup";
        let mk_msg = |id: Option<&str>, prompt: &str| RecordedBakaMessage {
            text: String::new(),
            attachments: Vec::new(),
            choices: Some(choices::NormalizedChoiceInput {
                id: id.map(str::to_owned),
                prompt: prompt.into(),
                mode: BakaChoiceMode::Single,
                options: vec![BakaChoiceOption {
                    id: "done".into(),
                    label: "Done".into(),
                    description: None,
                }],
                allow_other: false,
            }),
            handoff: None,
            reply_to_message_id: None,
        };

        // Same-batch duplicate (auto-derived D1 colliding with explicit D1) is rejected.
        let batch_err = baka
            .append(
                writer.clone(),
                artifacts.clone(),
                Vec::new(),
                session,
                "t0",
                false,
                "m0",
                "fp0",
                vec![mk_msg(None, "First"), mk_msg(Some("D1"), "Second")],
                99,
                None,
            )
            .await;
        assert!(batch_err.is_err(), "same-batch collision must fail");

        baka.append(
            writer.clone(),
            artifacts.clone(),
            Vec::new(),
            session,
            "t1",
            false,
            "m1",
            "fp1",
            vec![mk_msg(Some("dns_cutover"), "Cut over to 10.0.0.1")],
            100,
            None,
        )
        .await
        .expect("append initial card");

        // Second open card with the same id is rejected while first is still open.
        let dup_err = baka
            .append(
                writer.clone(),
                artifacts.clone(),
                Vec::new(),
                session,
                "t2",
                false,
                "m2",
                "fp2",
                vec![mk_msg(Some("dns_cutover"), "Duplicate")],
                101,
                None,
            )
            .await;
        assert!(dup_err.is_err(), "duplicate open choice id must fail");

        // After dismissing the first card, the id can be reused cleanly for a fresh card.
        let dismissed = baka
            .dismiss_open_choice_by_id(
                writer.clone(),
                session,
                "dns_cutover",
                Some("IP changed".into()),
                200,
            )
            .await
            .expect("dismiss")
            .expect("dismissed");
        assert!(matches!(
            dismissed,
            BakaChoiceDismissResult::Dismissed {
                choice_resolution_revision: 1,
                ..
            }
        ));
        assert!(baka.open_choices(session).await.unwrap().is_empty());

        baka.append(
            writer,
            artifacts,
            Vec::new(),
            session,
            "t3",
            false,
            "m3",
            "fp3",
            vec![mk_msg(Some("dns_cutover"), "Cut over to 10.0.0.9")],
            300,
            None,
        )
        .await
        .expect("reused id after dismiss succeeds");
        let open = baka.open_choices(session).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].sequence, 2);
        assert_eq!(open[0].choices.prompt, "Cut over to 10.0.0.9");
    }

    #[tokio::test]
    async fn baka_outbox_tail_and_before_paging_and_after_compat() {
        let (_dir, root, baka) = temp_baka_store("baka-tail-paging-").await;
        let writer = root.data_writer().unwrap();
        let storage = baka.storage.clone();
        let session = "s_outbox_tail";

        let mut mutations = Vec::with_capacity(251);
        for seq in 1..=250u64 {
            let msg = BakaMessage {
                worker_result: None,
                sequence: seq,
                message_id: format!("m-{seq}"),
                index: 0,
                text: format!("Reply #{seq}"),
                attachments: Vec::new(),
                choices: None,
                at: 10_000 + seq as i64,
                turn_id: Some(format!("turn-{seq}")),
                discovery: None,
                handoff: None,
                reply_to_message_id: None,
            };
            mutations.push(Mutation {
                key: message_key(session, seq),
                expected_revision: None,
                data: Data::Present(serde_json::to_value(msg).unwrap()),
            });
        }
        mutations.push(Mutation {
            key: head_key(session),
            expected_revision: None,
            data: Data::Present(
                serde_json::to_value(Head {
                    through: 250,
                    ..Head::default()
                })
                .unwrap(),
            ),
        });
        writer
            .write(storage.prepare_statement(mutations, &writer).unwrap())
            .await
            .unwrap();

        let (head1, page1, next_before1) = baka.page_before(session, None, 100).await.unwrap();
        assert_eq!(head1.through, 250);
        assert_eq!(page1.len(), 100);
        assert_eq!(page1.first().unwrap().sequence, 151);
        assert_eq!(page1.last().unwrap().sequence, 250);
        assert_eq!(next_before1, Some(151));

        let (_, page2, next_before2) = baka.page_before(session, next_before1, 100).await.unwrap();
        assert_eq!(page2.len(), 100);
        assert_eq!(page2.first().unwrap().sequence, 51);
        assert_eq!(page2.last().unwrap().sequence, 150);
        assert_eq!(next_before2, Some(51));

        let (_, page3, next_before3) = baka.page_before(session, next_before2, 100).await.unwrap();
        assert_eq!(page3.len(), 50);
        assert_eq!(page3.first().unwrap().sequence, 1);
        assert_eq!(page3.last().unwrap().sequence, 50);
        assert_eq!(next_before3, None);

        let (_, empty0, nb0) = baka.page_before(session, Some(0), 100).await.unwrap();
        assert!(empty0.is_empty());
        assert_eq!(nb0, None);
        let (_, empty1, nb1) = baka.page_before(session, Some(1), 100).await.unwrap();
        assert!(empty1.is_empty());
        assert_eq!(nb1, None);

        // Legacy forward paging stays identical.
        let (_, fwd1, more1) = baka.page(session, 0, 100).await.unwrap();
        assert_eq!(fwd1.first().unwrap().sequence, 1);
        assert_eq!(fwd1.last().unwrap().sequence, 100);
        assert!(more1);
        let (_, fwd2, more2) = baka.page(session, 100, 100).await.unwrap();
        assert_eq!(fwd2.first().unwrap().sequence, 101);
        assert_eq!(fwd2.last().unwrap().sequence, 200);
        assert!(more2);
        let (_, fwd3, more3) = baka.page(session, 200, 100).await.unwrap();
        assert_eq!(fwd3.first().unwrap().sequence, 201);
        assert_eq!(fwd3.last().unwrap().sequence, 250);
        assert!(!more3);

        // Sparse sequence gaps are walked back cleanly without dropping messages.
        let sparse = "s_outbox_sparse";
        let mut sparse_mutations = Vec::new();
        for seq in [1u64, 50, 200] {
            let msg = BakaMessage {
                worker_result: None,
                sequence: seq,
                message_id: format!("sm-{seq}"),
                index: 0,
                text: format!("Sparse #{seq}"),
                attachments: Vec::new(),
                choices: None,
                at: 20_000 + seq as i64,
                turn_id: Some(format!("st-{seq}")),
                discovery: None,
                handoff: None,
                reply_to_message_id: None,
            };
            sparse_mutations.push(Mutation {
                key: message_key(sparse, seq),
                expected_revision: None,
                data: Data::Present(serde_json::to_value(msg).unwrap()),
            });
        }
        sparse_mutations.push(Mutation {
            key: head_key(sparse),
            expected_revision: None,
            data: Data::Present(
                serde_json::to_value(Head {
                    through: 200,
                    ..Head::default()
                })
                .unwrap(),
            ),
        });
        writer
            .write(
                storage
                    .prepare_statement(sparse_mutations, &writer)
                    .unwrap(),
            )
            .await
            .unwrap();
        let (_, sp1, sp_nb1) = baka.page_before(sparse, None, 2).await.unwrap();
        assert_eq!(
            sp1.iter().map(|m| m.sequence).collect::<Vec<_>>(),
            vec![50, 200]
        );
        assert_eq!(sp_nb1, Some(50));
        let (_, sp2, sp_nb2) = baka.page_before(sparse, sp_nb1, 2).await.unwrap();
        assert_eq!(sp2.iter().map(|m| m.sequence).collect::<Vec<_>>(), vec![1]);
        assert_eq!(sp_nb2, None);
    }

    #[tokio::test]
    async fn append_persists_reply_to_message_id_and_rejects_blank_targets() {
        let (_dir, root, baka) = temp_baka_store("s_reply_target_").await;
        let writer = root.data_writer().expect("data writer");
        let artifacts = maka_agent_state::artifacts::ArtifactStore::new(writer.clone());
        let session = "s_baka_reply_target";
        let turn_id = "turn-reply-target";

        baka.append(
            writer.clone(),
            artifacts.clone(),
            Vec::new(),
            session,
            turn_id,
            true,
            "m-reply-1",
            "fp-reply-1",
            vec![
                RecordedBakaMessage {
                    text: "Answering your earlier question.".into(),
                    attachments: Vec::new(),
                    choices: None,
                    handoff: None,
                    reply_to_message_id: Some("user-msg-1".into()),
                },
                RecordedBakaMessage {
                    text: "Ordinary adjacent follow-up.".into(),
                    attachments: Vec::new(),
                    choices: None,
                    handoff: None,
                    reply_to_message_id: None,
                },
            ],
            10_000,
            None,
        )
        .await
        .expect("append reply messages");

        let (_, forward, more) = baka.page(session, 0, 20).await.unwrap();
        assert!(!more);
        assert_eq!(forward.len(), 2);
        assert_eq!(
            forward[0].reply_to_message_id.as_deref(),
            Some("user-msg-1")
        );
        assert_eq!(forward[1].reply_to_message_id, None);

        let (_, tail, next_before) = baka.page_before(session, None, 20).await.unwrap();
        assert_eq!(next_before, None);
        assert_eq!(tail, forward);

        // Legacy persisted JSON without `replyToMessageId` deserializes cleanly as `None`.
        let legacy_json = serde_json::json!({
            "sequence": 9,
            "messageId": "m-legacy",
            "index": 0,
            "text": "Legacy Baka reply",
            "at": 11_000,
            "turnId": "turn-legacy"
        });
        let legacy: BakaMessage = serde_json::from_value(legacy_json).expect("legacy BakaMessage");
        assert_eq!(legacy.reply_to_message_id, None);

        // prepare_baka_reply rejects blank replyToMessageId and distinguishes fingerprints.
        let blank_reply_err = prepare_baka_reply(
            "m-blank-reply".into(),
            vec![SendUserMessage {
                text: "Hello".into(),
                attachments: Vec::new(),
                choices: None,
                handoff: None,
                reply_to_message_id: Some("   ".into()),
            }],
            None,
            false,
        );
        assert!(blank_reply_err.is_err());

        let fp_plain = prepare_baka_reply(
            "m-fp".into(),
            vec![SendUserMessage {
                text: "Done".into(),
                attachments: Vec::new(),
                choices: None,
                handoff: None,
                reply_to_message_id: None,
            }],
            None,
            false,
        )
        .expect("fp_plain")
        .fingerprint;
        let fp_reply = prepare_baka_reply(
            "m-fp".into(),
            vec![SendUserMessage {
                text: "Done".into(),
                attachments: Vec::new(),
                choices: None,
                handoff: None,
                reply_to_message_id: Some(" msg-1 ".into()),
            }],
            None,
            false,
        )
        .expect("fp_reply")
        .fingerprint;
        assert_eq!(
            fp_reply,
            hex::encode(Sha256::digest(br#"[[["Done",[],null,null,"msg-1"]],null]"#))
        );
        assert_ne!(fp_plain, fp_reply);
    }

    #[tokio::test]
    async fn sweep_expired_choices_handles_off_unexpired_expiry_shortening_and_idempotency() {
        use crate::contract::{
            BakaChoiceDismissActor, BakaChoiceMode, BakaChoiceOption, BakaChoicePrompt,
        };
        use maka_agent_facts::configuration::policy::BakaChoiceAutoExpire;

        let (_dir, root, baka) = temp_baka_store("s_expire_").await;
        let session = "s_expire_baka";
        let writer = root.data_writer().unwrap();
        let storage = &baka.storage;

        let base_ms = 1_700_000_000_000i64;
        let hour_ms = 60 * 60 * 1_000i64;
        let day_ms = 24 * hour_ms;
        let ages = [
            (1u64, "c_4d", base_ms - 4 * day_ms),
            (2u64, "c_30h", base_ms - 30 * hour_ms),
            (3u64, "c_2h", base_ms - 2 * hour_ms),
        ];
        let mut open_items = Vec::new();
        let mut mutations = Vec::new();
        for (seq, id, at) in ages {
            let prompt = BakaChoicePrompt {
                id: id.into(),
                prompt: format!("Prompt {id}"),
                mode: BakaChoiceMode::Single,
                options: vec![BakaChoiceOption {
                    id: "ok".into(),
                    label: "OK".into(),
                    description: None,
                }],
                allow_other: false,
                resolution: None,
            };
            open_items.push(BakaOpenChoice {
                sequence: seq,
                turn_id: Some(format!("turn-{seq}")),
                at,
                choices: prompt.clone(),
            });
            mutations.push(Mutation {
                key: message_key(session, seq),
                expected_revision: None,
                data: Data::Present(
                    serde_json::to_value(BakaMessage {
                        worker_result: None,
                        discovery: None,
                        sequence: seq,
                        message_id: format!("m-{seq}"),
                        index: 0,
                        text: format!("Msg {seq}"),
                        attachments: Vec::new(),
                        choices: Some(prompt),
                        at,
                        turn_id: Some(format!("turn-{seq}")),
                        handoff: None,
                        reply_to_message_id: None,
                    })
                    .unwrap(),
                ),
            });
        }
        mutations.push(Mutation {
            key: head_key(session),
            expected_revision: None,
            data: Data::Present(
                serde_json::to_value(Head {
                    through: 3,
                    ..Head::default()
                })
                .unwrap(),
            ),
        });
        mutations.push(Mutation {
            key: open_choices_key(session),
            expected_revision: None,
            data: Data::Present(
                serde_json::to_value(OpenChoicesIndex { items: open_items }).unwrap(),
            ),
        });
        writer
            .write(storage.prepare_statement(mutations, &writer).unwrap())
            .await
            .unwrap();

        let mut changes = baka.changed.subscribe();
        changes.borrow_and_update();

        assert_eq!(
            baka.sweep_expired_choices_for_session(
                writer.clone(),
                session,
                BakaChoiceAutoExpire::Off,
                base_ms,
            )
            .await
            .unwrap(),
            0
        );
        assert_eq!(baka.open_choices(session).await.unwrap().len(), 3);
        assert!(!changes.has_changed().unwrap());

        assert_eq!(
            baka.sweep_expired_choices_for_session(
                writer.clone(),
                session,
                BakaChoiceAutoExpire::After7d,
                base_ms,
            )
            .await
            .unwrap(),
            0
        );
        assert_eq!(baka.open_choices(session).await.unwrap().len(), 3);

        assert_eq!(
            baka.sweep_expired_choices_for_session(
                writer.clone(),
                session,
                BakaChoiceAutoExpire::After3d,
                base_ms,
            )
            .await
            .unwrap(),
            1
        );
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();

        let remaining_after_3d = baka.open_choices(session).await.unwrap();
        assert_eq!(
            remaining_after_3d
                .iter()
                .map(|c| c.sequence)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        let msg1 = baka.outbox_message(session, 1).await.unwrap().unwrap();
        let res1 = msg1.choices.unwrap().resolution.expect("seq 1 expired");
        assert_eq!(res1.dismissed_by, Some(BakaChoiceDismissActor::System));
        assert_eq!(res1.note.as_deref(), Some("Expired after 3d"));
        assert_eq!(res1.resolved_at, base_ms);
        assert_eq!(res1.message_id, None);
        assert_eq!(res1.turn_id, None);

        let head_after_3d = baka
            .read::<Head>(&head_key(session))
            .await
            .unwrap()
            .1
            .unwrap();
        let rev_after_3d = head_after_3d.choice_resolution.as_ref().unwrap().revision;
        assert_eq!(rev_after_3d, 1);

        assert_eq!(
            baka.sweep_expired_choices_for_session(
                writer.clone(),
                session,
                BakaChoiceAutoExpire::After3d,
                base_ms + 1_000,
            )
            .await
            .unwrap(),
            0
        );
        assert!(!changes.has_changed().unwrap());
        let head_idempotent = baka
            .read::<Head>(&head_key(session))
            .await
            .unwrap()
            .1
            .unwrap();
        assert_eq!(
            head_idempotent.choice_resolution.as_ref().unwrap().revision,
            rev_after_3d
        );

        assert_eq!(
            baka.sweep_expired_choices_for_session(
                writer.clone(),
                session,
                BakaChoiceAutoExpire::After24h,
                base_ms,
            )
            .await
            .unwrap(),
            1
        );
        assert!(changes.has_changed().unwrap());
        let remaining_after_24h = baka.open_choices(session).await.unwrap();
        assert_eq!(
            remaining_after_24h
                .iter()
                .map(|c| c.sequence)
                .collect::<Vec<_>>(),
            vec![3]
        );
        let msg2 = baka.outbox_message(session, 2).await.unwrap().unwrap();
        let res2 = msg2.choices.unwrap().resolution.expect("seq 2 expired");
        assert_eq!(res2.dismissed_by, Some(BakaChoiceDismissActor::System));
        assert_eq!(res2.note.as_deref(), Some("Expired after 24h"));

        let seq3_created = base_ms - 2 * hour_ms;
        assert_eq!(
            baka.sweep_expired_choices_for_session(
                writer.clone(),
                session,
                BakaChoiceAutoExpire::After24h,
                seq3_created + day_ms - 1,
            )
            .await
            .unwrap(),
            0
        );
        assert_eq!(baka.open_choices(session).await.unwrap().len(), 1);
        assert_eq!(
            baka.sweep_expired_choices_for_session(
                writer,
                session,
                BakaChoiceAutoExpire::After24h,
                seq3_created + day_ms,
            )
            .await
            .unwrap(),
            1
        );
        assert!(baka.open_choices(session).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn sweep_expired_choices_batches_in_single_tx_and_handles_multiple_batches() {
        use crate::contract::{
            BakaChoiceDismissActor, BakaChoiceMode, BakaChoiceOption, BakaChoicePrompt,
        };
        use maka_agent_facts::configuration::policy::BakaChoiceAutoExpire;

        let (_dir, root, baka) = temp_baka_store("s_batch_exp_").await;
        let session = "s_batch_exp_baka";
        let writer = root.data_writer().unwrap();
        let storage = &baka.storage;

        let base_ms = 1_700_000_000_000i64;
        let hour_ms = 60 * 60 * 1_000i64;
        let expired_count = choices::BAKA_CHOICE_EXPIRY_BATCH_SIZE + 7;
        let fresh_count = 2usize;
        let total = expired_count + fresh_count;

        let mut open_items = Vec::with_capacity(total);
        let mut mutations = Vec::with_capacity(total + 2);
        for i in 1..=total {
            let seq = i as u64;
            let at = if i <= expired_count {
                base_ms - 30 * hour_ms
            } else {
                base_ms - hour_ms
            };
            let prompt = BakaChoicePrompt {
                id: format!("c_{seq}"),
                prompt: format!("Prompt {seq}"),
                mode: BakaChoiceMode::Single,
                options: vec![BakaChoiceOption {
                    id: "ok".into(),
                    label: "OK".into(),
                    description: None,
                }],
                allow_other: false,
                resolution: None,
            };
            open_items.push(BakaOpenChoice {
                sequence: seq,
                turn_id: Some(format!("turn-{seq}")),
                at,
                choices: prompt.clone(),
            });
            mutations.push(Mutation {
                key: message_key(session, seq),
                expected_revision: None,
                data: Data::Present(
                    serde_json::to_value(BakaMessage {
                        worker_result: None,
                        discovery: None,
                        sequence: seq,
                        message_id: format!("m-{seq}"),
                        index: 0,
                        text: format!("Msg {seq}"),
                        attachments: Vec::new(),
                        choices: Some(prompt),
                        at,
                        turn_id: Some(format!("turn-{seq}")),
                        handoff: None,
                        reply_to_message_id: None,
                    })
                    .unwrap(),
                ),
            });
        }
        mutations.push(Mutation {
            key: head_key(session),
            expected_revision: None,
            data: Data::Present(
                serde_json::to_value(Head {
                    through: total as u64,
                    ..Head::default()
                })
                .unwrap(),
            ),
        });
        mutations.push(Mutation {
            key: open_choices_key(session),
            expected_revision: None,
            data: Data::Present(
                serde_json::to_value(OpenChoicesIndex { items: open_items }).unwrap(),
            ),
        });
        writer
            .write(storage.prepare_statement(mutations, &writer).unwrap())
            .await
            .unwrap();

        let (open_rev_before, _) = baka
            .read::<OpenChoicesIndex>(&open_choices_key(session))
            .await
            .unwrap();
        let (head_rev_before, _) = baka.read::<Head>(&head_key(session)).await.unwrap();

        let swept = baka
            .sweep_expired_choices_for_session(
                writer,
                session,
                BakaChoiceAutoExpire::After24h,
                base_ms,
            )
            .await
            .unwrap();
        assert_eq!(swept, expired_count);

        let (open_rev_after, open_after) = baka
            .read::<OpenChoicesIndex>(&open_choices_key(session))
            .await
            .unwrap();
        let (head_rev_after, head_after) = baka.read::<Head>(&head_key(session)).await.unwrap();
        let expected_batches =
            expired_count.div_ceil(choices::BAKA_CHOICE_EXPIRY_BATCH_SIZE) as u64;
        assert_eq!(
            open_rev_after,
            Some(open_rev_before.unwrap() + expected_batches)
        );
        assert_eq!(
            head_rev_after,
            Some(head_rev_before.unwrap() + expected_batches)
        );
        assert_eq!(
            head_after
                .unwrap()
                .choice_resolution
                .as_ref()
                .map(|u| u.revision),
            Some(expired_count as u64)
        );
        let remaining_seqs: Vec<u64> = open_after
            .unwrap()
            .items
            .into_iter()
            .map(|item| item.sequence)
            .collect();
        assert_eq!(
            remaining_seqs,
            vec![(expired_count + 1) as u64, (expired_count + 2) as u64]
        );
        let first_expired = baka.outbox_message(session, 1).await.unwrap().unwrap();
        let first_res = first_expired.choices.unwrap().resolution.unwrap();
        assert_eq!(first_res.dismissed_by, Some(BakaChoiceDismissActor::System));
        assert_eq!(first_res.note.as_deref(), Some("Expired after 24h"));
        let last_expired = baka
            .outbox_message(session, expired_count as u64)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            last_expired
                .choices
                .unwrap()
                .resolution
                .unwrap()
                .dismissed_by,
            Some(BakaChoiceDismissActor::System)
        );
    }

    enum FakeDecisionReply {
        Probability(f64),
        Failed(&'static str),
        DelayThenProbability(std::time::Duration, f64),
        IgnoreCancelDelay(std::time::Duration, f64),
    }

    struct FakeDecisionsService {
        available: bool,
        reply: FakeDecisionReply,
        status_calls: std::sync::atomic::AtomicUsize,
        evaluate_calls: std::sync::atomic::AtomicUsize,
        last_evaluate_input: std::sync::Mutex<Option<Value>>,
    }

    impl FakeDecisionsService {
        fn new(available: bool, reply: FakeDecisionReply) -> Arc<Self> {
            Arc::new(Self {
                available,
                reply,
                status_calls: std::sync::atomic::AtomicUsize::new(0),
                evaluate_calls: std::sync::atomic::AtomicUsize::new(0),
                last_evaluate_input: std::sync::Mutex::new(None),
            })
        }
    }

    impl maka_host_runtime::application::Handler for FakeDecisionsService {
        fn call(
            &self,
            name: String,
            input: Value,
            context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, maka_host_runtime::application::HandlerResult>
        {
            use maka_host_runtime::application::{HandlerError, HandlerValue};
            use maka_workspace_api::decisions_api::{
                Answer, EvaluationResult, Protocol, ResultValue, Status, Usage, YES_NO_QUESTION,
            };
            match name.as_str() {
                "status" => {
                    self.status_calls
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let status = Status {
                        available: self.available,
                        protocol: self.available.then_some(Protocol::Jev),
                    };
                    Box::pin(async move {
                        Ok(HandlerValue::Json(
                            serde_json::to_value(status).expect("status json"),
                        ))
                    })
                }
                "evaluate" => {
                    self.evaluate_calls
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    *self
                        .last_evaluate_input
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = Some(input);
                    let reply = match &self.reply {
                        FakeDecisionReply::Probability(p) => FakeDecisionReply::Probability(*p),
                        FakeDecisionReply::Failed(msg) => FakeDecisionReply::Failed(msg),
                        FakeDecisionReply::DelayThenProbability(d, p) => {
                            FakeDecisionReply::DelayThenProbability(*d, *p)
                        }
                        FakeDecisionReply::IgnoreCancelDelay(d, p) => {
                            FakeDecisionReply::IgnoreCancelDelay(*d, *p)
                        }
                    };
                    Box::pin(async move {
                        let probability = match reply {
                            FakeDecisionReply::Probability(p) => p,
                            FakeDecisionReply::Failed(msg) => {
                                return Ok(HandlerValue::Json(
                                    serde_json::to_value(ResultValue::Failed {
                                        message: msg.into(),
                                    })
                                    .expect("failed json"),
                                ));
                            }
                            FakeDecisionReply::DelayThenProbability(delay, p) => {
                                tokio::select! {
                                    _ = context.scope().cancellation.cancelled() => {
                                        return Err(HandlerError::from("cancelled".to_owned()));
                                    }
                                    _ = tokio::time::sleep(delay) => p,
                                }
                            }
                            FakeDecisionReply::IgnoreCancelDelay(delay, p) => {
                                tokio::time::sleep(delay).await;
                                p
                            }
                        };
                        let value = EvaluationResult {
                            model: "fake-decision".into(),
                            answers: BTreeMap::from([(
                                YES_NO_QUESTION.into(),
                                Answer::Predicate { probability },
                            )]),
                            usage: Usage {
                                input_tokens: 10,
                                output_tokens: 2,
                            },
                        };
                        Ok(HandlerValue::Json(
                            serde_json::to_value(ResultValue::Completed { value })
                                .expect("completed json"),
                        ))
                    })
                }
                other => {
                    let msg = format!("unexpected method {other}");
                    Box::pin(async move { Err(HandlerError::from(msg)) })
                }
            }
        }
    }

    pub(in crate::owner) async fn open_baka_on(
        fx: &super::settings_test_support::Boundary,
    ) -> String {
        let opened = fx
            .mutate(
                "openBaka",
                serde_json::json!({ "workspace": { "kind": "directory", "path": fx.ws_path } }),
            )
            .await;
        assert_eq!(opened["kind"], "opened", "{opened}");
        opened["sessionId"].as_str().expect("baka session").into()
    }

    pub(super) async fn send_baka(
        fx: &super::settings_test_support::Boundary,
        baka_id: &str,
        message: &str,
    ) -> Value {
        fx.send(
            baka_id,
            serde_json::json!({ "message": message, "backend": fx.backend() }),
        )
        .await
    }

    #[test]
    fn desktop_move_requires_one_destination() {
        use serde_json::json;
        for input in [
            json!({}),
            json!({"position":"elsewhere"}),
            json!({"x":0}),
            json!({"x":0,"y":1.1}),
            json!({"x":-0.01,"y":0}),
            json!({"position":"auto","x":0,"y":1}),
            json!({"position":"cursor","target":null}),
        ] {
            assert!(desktop_move(input.clone()).is_err(), "{input}");
        }
        assert_eq!(
            desktop_move(json!({"x":0,"y":1})).unwrap(),
            DesktopMove::Point { x: 0., y: 1. }
        );
        for position in [
            "cursor",
            "auto",
            "top_left",
            "top_center",
            "top_right",
            "left",
            "center",
            "right",
            "bottom_left",
            "bottom_center",
            "bottom_right",
        ] {
            let input = json!({"position":position});
            assert_eq!(
                serde_json::to_value(desktop_move(input.clone()).unwrap()).unwrap(),
                input
            );
        }
    }

    #[tokio::test]
    async fn desktop_tracks_an_exact_publication_and_hides_without_changing_it() {
        use super::settings_test_support::{Boundary, Script, mock_ai, tool_call};
        use serde_json::json;

        let (script, _, _) = Script::new();
        let mock = mock_ai(script, |_, _, n| async move {
            let (tool, input) = match n {
                0 => (SEND_USER, json!({"messageId":"report","messages":[{"text":"first"},{"text":"second"}]})),
                1 => (SHOW_ON_DESKTOP, json!({"attention":"expand","target":{"kind":"message","messageId":" report ","index":1}})),
                3 | 5 => (MOVE_ON_DESKTOP, json!({"position":"cursor"})),
                7 => (HIDE_FROM_DESKTOP, json!({})),
                _ => (SLEEP, json!({})),
            };
            tool_call(format!("call-{n}"), tool, input)
        }).await;
        let fx = Boundary::open(mock, true).await;
        let baka = open_baka_on(&fx).await;
        let request = fx.request();
        let watch = || {
            request
                .subscribe(
                    "agent",
                    0,
                    "watchDesktopOverlay".into(),
                    json!({}),
                    Default::default(),
                )
                .unwrap()
        };
        let mut stream = watch().await.unwrap();
        let hidden = json!({"kind":"hidden"});
        assert_eq!(stream.recv().await.unwrap(), hidden);
        let sent = send_baka(&fx, &baka, "show report").await;
        fx.wait_done(&baka, &sent).await;
        let shown = json!({"kind":"shown","attention":"expand","target":{"kind":"message","sessionId":baka,"sequence":2}});
        assert_eq!(watch().await.unwrap().recv().await.unwrap(), shown);
        assert_eq!(stream.recv().await.unwrap(), shown);
        let page = fx.query("bakaOutbox", json!({})).await;
        for seq in 1..=2 {
            let sent = send_baka(&fx, &baka, "come here").await;
            fx.wait_done(&baka, &sent).await;
            assert_eq!(
                stream.recv().await.unwrap(),
                json!({"kind":"moved","seq":seq,"destination":{"position":"cursor"}})
            );
            assert_eq!(watch().await.unwrap().recv().await.unwrap(), shown);
        }
        let sent = send_baka(&fx, &baka, "hide report").await;
        fx.wait_done(&baka, &sent).await;
        assert_eq!(watch().await.unwrap().recv().await.unwrap(), hidden);
        assert_eq!(stream.recv().await.unwrap(), hidden);
        assert_eq!(fx.query("bakaOutbox", json!({})).await, page);
    }

    #[tokio::test]
    async fn desktop_retires_only_after_a_relevant_lifecycle_commit() {
        use super::settings_test_support::{
            Boundary, Script, last_tool, last_user, mock_ai, tool_call,
        };
        use serde_json::json;
        let mock = mock_ai(Arc::new(Script::default()), |_, req, n| async move {
            if last_tool(&req).is_some() {
                return tool_call(format!("sleep-{n}"), SLEEP, json!({}));
            }
            let session = last_user(&req).lines().last().unwrap();
            tool_call(
                format!("show-{n}"),
                SHOW_ON_DESKTOP,
                json!({"target":{"kind":"session","sessionId":session},"attention":"glance"}),
            )
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let baka = open_baka_on(&fx).await;
        let peer = fx.create_session_with_tools("peer", &[]).await;
        let room = fx
            .mutate(
                "create",
                json!({"kind":"room","labels":[],"title":"room",
            "workspace":{"kind":"directory","path":fx.ws_path}}),
            )
            .await;
        let show = async |id: &str| {
            let sent = send_baka(&fx, &baka, id).await;
            fx.wait_done(&baka, &sent).await;
        };
        let change = async |id: &str, action: &str| {
            let revision = fx.owner.session(id).await.unwrap().revision;
            fx.mutate(
                "changeSession",
                json!({"sessionId":id,"expectedRevision":revision,"action":action}),
            )
            .await
        };
        let state = fx.owner.desktop_overlay_changes();
        let hidden = || matches!(*state.borrow(), DesktopOverlayState::Hidden);
        show(room["session"]["id"].as_str().unwrap()).await;
        assert!(hidden());
        show(&peer).await;
        assert!(!hidden());
        assert_eq!(change(&peer, "archive").await["kind"], "changed");
        assert!(hidden());
        assert_eq!(change(&peer, "restore").await["kind"], "changed");
        show(&peer).await;
        assert!(!hidden());
        assert_eq!(change(&peer, "remove").await["kind"], "removed");
        assert!(hidden());
        show(&baka).await;
        assert!(!hidden());
        assert_eq!(change(&baka, "archive").await["kind"], "changed");
        assert!(hidden());
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn realtime_delegation_includes_the_late_half_of_the_same_utterance() {
        use super::settings_test_support::{
            Boundary, Script, last_baka_user, mock_ai, strip_user_message_id_header, tool_call,
        };
        use crate::owner::realtime::driver;
        use maka_model::duplex::{
            Context, Event, RealtimeModelAdapter, TranscriptEvent, openai_live::OpenAiLive,
        };
        use serde_json::json;
        use tokio::sync::{mpsc, watch};

        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            script
                .outputs
                .lock()
                .await
                .push(last_baka_user(&req).to_owned());
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let session = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &session, "initial").await;
        fx.wait_done(&session, &sent).await;
        let request = fx.request();
        let (call, setup) = driver::open(
            &fx.owner,
            &request,
            maka_model::duplex::RealtimeProtocol::OpenaiLive,
            "live".into(),
            false,
            true,
            None,
            Default::default(),
        )
        .await
        .unwrap();
        let mut live = OpenAiLive::default();
        live.open(setup).unwrap();
        live.receive(json!({"type":"session.started"})).unwrap();
        let (tx, events) = mpsc::channel(8);
        for batch in [
            live.receive(json!({"type":"session.input_transcript.delta","delta":"帮我查一下","start_ms":0,"end_ms":300})).unwrap(),
            live.append_context(Context::UserEndpoint { through_ms: 800 }).unwrap(),
            live.receive(json!({"type":"session.input_transcript.delta","delta":"明天的天气","start_ms":300,"end_ms":640})).unwrap(),
            live.receive(json!({"type":"session.delegation.created","offset_ms":800,"delegation":{"id":"weather","target":"client"}})).unwrap(),
        ] {
            for event in batch.events {
                if !matches!(event, Event::Transcript(TranscriptEvent::Updated { .. })) {
                    tx.send(event).await.unwrap();
                }
            }
        }
        drop(tx);
        let (input, _output) = mpsc::channel(8);
        let started = maka_agent_facts::durable::UnixMillis(now() as i64 - 800);
        let (_continuity_tx, continuity_rx) = mpsc::channel(1);
        driver::drive(
            call,
            &request,
            events,
            continuity_rx,
            None,
            input,
            watch::channel(0).1,
            started,
            live.capabilities().context,
            None,
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            script.wait_for("帮我查一下").await;
            fx.wait_idle(&session).await;
        })
        .await
        .unwrap();
        let messages = script.all().await;
        fx.shutdown().await;
        assert_eq!(
            strip_user_message_id_header(messages.last().unwrap()),
            "帮我查一下明天的天气"
        );
    }

    #[tokio::test]
    async fn realtime_delegation_serializes_in_baka_without_changing_outbox_cursor() {
        use super::settings_test_support::{
            Boundary, Script, last_baka_user, mock_ai, returned_result, tool_call,
        };
        use crate::owner::realtime::{FinalSpeech, Host, Played};
        use maka_agent_facts::durable::{FactId, UnixMillis};
        use serde_json::json;
        let (script, started, release) = Script::new();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let mock = mock_ai(script.clone(), move |script, req, n| {
            let seen = seen.clone();
            async move {
                if req
                    .system_text
                    .as_deref()
                    .is_some_and(|s| s.contains("Summarize the call history"))
                {
                    return super::settings_test_support::reply("The user chose to continue.");
                }
                let user = last_baka_user(&req).to_owned();
                seen.lock().await.push((
                    req.system_text.clone(),
                    req.messages
                        .iter()
                        .map(|m| m.text.clone())
                        .collect::<Vec<_>>(),
                ));
                script.outputs.lock().await.push(user.clone());
                if user.contains("delegate one") {
                    script.pause().await;
                }
                tool_call(format!("sleep-{n}"), SLEEP, json!({}))
            }
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let session = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &session, "initial").await;
        fx.wait_done(&session, &sent).await;
        let scope = maka_capabilities::call::Issuer::default()
            .issue(
                maka_capabilities::call::Identity::Native,
                CancellationToken::new(),
            )
            .unwrap();
        let mut call = Host(Arc::downgrade(&fx.owner))
            .open(&scope, "minicpm".into(), "o5".into())
            .await
            .unwrap();
        assert_eq!(call.execution().session_id, session);
        let before = fx.query("bakaOutbox", json!({"tail":true})).await;
        let occurred = UnixMillis(now() as i64);
        let unheard = FinalSpeech::Baka {
            text: "不要猜".into(),
            played: Played::Interrupted {
                aligned_prefix: None,
            },
            outbox_ref: None,
        };
        assert_eq!(
            call.finalize(FactId::new(), occurred, unheard, false)
                .await
                .unwrap(),
            None
        );
        let line = FinalSpeech::Baka {
            text: "先提交然后发布".into(),
            played: Played::Interrupted {
                aligned_prefix: Some("先提交".into()),
            },
            outbox_ref: None,
        };
        call.finalize(FactId::new(), occurred, line, false)
            .await
            .unwrap();
        let after = fx.query("bakaOutbox", json!({"tail":true})).await;
        assert!(after.get("utterances").is_none());
        assert_eq!(after["calls"][0]["count"], 1);
        let body = fx
            .query(
                "bakaOutbox",
                json!({"callId":call.execution().run_id,"sessionId":session}),
            )
            .await;
        assert_eq!(body["utterances"][0]["text"], "先提交");
        assert_eq!(after["through"], before["through"]);
        assert_eq!(after["readThrough"], before["readThrough"]);
        let result = call
            .tool("op", GET_RUNTIME_SNAPSHOT.into(), json!({}))
            .await
            .unwrap();
        assert_eq!(
            result.0,
            maka_agent_facts::tool_call::ToolSettlement::Returned,
            "{result:?}"
        );
        assert_eq!(
            result,
            call.tool("op", GET_RUNTIME_SNAPSHOT.into(), json!({}))
                .await
                .unwrap()
        );
        let one = call
            .delegate_to_main_model("one", "delegate one".into(), &fx.request())
            .await
            .unwrap();
        assert_eq!(returned_result(&one).unwrap()["kind"], "queued");
        tokio::time::timeout(Duration::from_secs(20), started)
            .await
            .unwrap()
            .unwrap();
        let two = call
            .delegate_to_main_model("two", "delegate two".into(), &fx.request())
            .await
            .unwrap();
        assert_eq!(returned_result(&two).unwrap()["kind"], "queued");
        assert_eq!(script.count("delegate two").await, 0);
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(20), script.wait_for("delegate two"))
            .await
            .unwrap();
        fx.wait_idle(&session).await;
        assert_eq!(script.count("delegate one").await, 1);
        assert_eq!(script.count("delegate two").await, 1);
        let captured = requests.lock().await;
        assert_eq!(captured.len(), 3);
        for pair in captured.windows(2) {
            assert_eq!(pair[0].0, pair[1].0);
            assert!(pair[1].1.starts_with(&pair[0].1));
        }
        assert_eq!(captured[2].1.join("").matches("先提交").count(), 1);
        assert!(!captured[2].1.join("").contains("然后发布"));
        drop(captured);
        let filler = || FinalSpeech::User {
            text: "嗯".into(),
            backchannel: true,
        };
        assert_eq!(
            call.finalize(FactId::new(), occurred, filler(), false)
                .await
                .unwrap(),
            None
        );
        let (status,output)=call.tool("confirm",SEND_USER.into(),json!({
            "messageId":"confirm","messages":[{"choices":{"id":"ship","prompt":"继续吗？","options":[{"id":"go","label":"继续"}]}}]
        })).await.unwrap();
        assert_eq!(
            status,
            maka_agent_facts::tool_call::ToolSettlement::Returned,
            "{output}"
        );
        let evidence = FactId::new();
        let page = fx.query("bakaOutbox", json!({"tail":true})).await;
        let shown = page["openChoices"][0]["at"].as_i64().unwrap();
        while (now() as i64) <= shown {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            call.finalize(evidence, UnixMillis(now() as i64), filler(), false)
                .await
                .unwrap(),
            Some(evidence)
        );
        let voice = crate::owner::realtime::VoiceChoice {
            sequence: page["openChoices"][0]["sequence"].as_u64().unwrap(),
            choice_id: "ship".into(),
            selected_option_ids: vec!["go".into()],
            note: None,
            utterance_id: evidence,
        };
        let resolved = returned_result(
            &call
                .respond_baka_choice(voice, &fx.request())
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(resolved["resolution"]["utteranceId"], evidence.to_string());
        assert_eq!(resolved["kind"], "resolved", "{resolved}");
        fx.wait_idle(&session).await;
        use crate::owner::realtime::Boundary as Window;
        for i in 0..8u64 {
            call.finalize(
                FactId::new(),
                UnixMillis(now() as i64),
                FinalSpeech::User {
                    text: format!("轮次{i}: {}", "测试长上下文".repeat(150)),
                    backchannel: false,
                },
                false,
            )
            .await
            .unwrap();
        }
        let before = script.calls.load(std::sync::atomic::Ordering::SeqCst);
        let rebuild = call
            .project(
                "doc",
                Window::Rebuild {
                    budget: maka_model::duplex::RollBudget {
                        effective_limit_tokens: Some(16_384),
                        tighten: false,
                    },
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rebuild.refresh.is_none());
        let (full, duplicate) = tokio::try_join!(
            call.project(
                "doc",
                Window::Prewarm {
                    effective_limit_tokens: Some(16_384),
                },
                &[],
            ),
            call.project(
                "doc",
                Window::Open {
                    effective_limit_tokens: Some(16_384),
                },
                &[],
            )
        )
        .unwrap();
        assert_ne!(full.refresh.is_some(), duplicate.refresh.is_some());
        let digest = full
            .refresh
            .or(duplicate.refresh)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(digest.digest_text, "The user chose to continue.");
        let cached = call
            .project(
                "doc",
                Window::Open {
                    effective_limit_tokens: Some(16_384),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(cached.refresh.is_none());
        assert!(
            cached
                .bootstrap
                .digest
                .contains("The user chose to continue.")
        );
        assert!(
            cached
                .bootstrap
                .recent
                .iter()
                .any(|line| line.contains("轮次7")),
            "verbatim tail must keep latest turns intact: {:?}",
            cached.bootstrap.recent
        );
        assert_eq!(
            script.calls.load(std::sync::atomic::Ordering::SeqCst),
            before + 1
        );
        call.close().await.unwrap();
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn realtime_live_digest_covers_over_256_backlog_without_skipping_oldest() {
        use super::settings_test_support::{Boundary, Script, mock_ai};
        use crate::owner::realtime::{Boundary as Window, FinalSpeech, Host};
        use maka_agent_facts::durable::{FactId, UnixMillis};

        let (script, _, _) = Script::new();
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = captured.clone();
        let mock = mock_ai(script, move |_script, req, _n| {
            let seen = seen.clone();
            async move {
                if req
                    .system_text
                    .as_deref()
                    .is_some_and(|s| s.contains("Summarize the call history"))
                {
                    let body = req
                        .messages
                        .iter()
                        .map(|m| m.text.clone())
                        .collect::<Vec<_>>()
                        .join("\n");
                    seen.lock().await.push(body);
                    return super::settings_test_support::reply("Covered oldest prefix.");
                }
                super::settings_test_support::reply("ok")
            }
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let session = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &session, "initial").await;
        fx.wait_done(&session, &sent).await;
        let scope = maka_capabilities::call::Issuer::default()
            .issue(
                maka_capabilities::call::Identity::Native,
                CancellationToken::new(),
            )
            .unwrap();
        let mut call = Host(Arc::downgrade(&fx.owner))
            .open(&scope, "minicpm".into(), "o5".into())
            .await
            .unwrap();
        // Record 270 utterances (> 256 single-page window) in monotonic order.
        let base_ts = now() as i64 - 500_000;
        let mut seqs = Vec::with_capacity(270);
        for i in 1..=270u64 {
            call.finalize(
                FactId::new(),
                UnixMillis(base_ts + i as i64),
                FinalSpeech::User {
                    text: format!("backlog-turn-{i:03} alpha"),
                    backchannel: false,
                },
                false,
            )
            .await
            .unwrap();
        }
        let all_forward = fx
            .owner
            .durable
            .utterances_after(fx.owner.run_owner(), session.clone(), 0, 300)
            .await
            .unwrap();
        assert_eq!(all_forward.len(), 270);
        seqs.extend(all_forward.iter().map(|(seq, _)| *seq));
        let seq_256 = seqs[255];

        let proj = call
            .project(
                "voice call",
                Window::Prewarm {
                    effective_limit_tokens: Some(16_384),
                },
                &[],
            )
            .await
            .unwrap();
        // Verbatim Tail still preserves the very latest turns (270) from the tail page.
        assert!(
            proj.bootstrap
                .recent
                .iter()
                .any(|line| line.contains("backlog-turn-270")),
            "verbatim tail must keep newest turns: {:?}",
            proj.bootstrap.recent
        );
        // Background digest must start from backlog-turn-001 (oldest) and stop at <= seq_256.
        let digest = proj.refresh.unwrap().await.unwrap().unwrap();
        assert!(
            digest.up_to_sequence <= seq_256,
            "watermark {} must not advance past forward prefix page ceiling {}",
            digest.up_to_sequence,
            seq_256
        );
        let prompts = captured.lock().await;
        assert_eq!(prompts.len(), 1);
        assert!(
            prompts[0].contains("backlog-turn-001"),
            "digest input must start from the oldest unsummarized utterance, not skip 1..=14"
        );
        assert!(
            !prompts[0].contains("backlog-turn-270"),
            "digest input must never swallow the Verbatim Sliding Tail"
        );
        call.close().await.unwrap();
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn realtime_outbox_messages_after_skips_over_100_pre_compaction_entries() {
        let (_dir, _root, baka) = temp_baka_store("baka-compaction-outbox-").await;
        let storage = baka.storage.clone();
        let session = "s_outbox_compaction";
        let baseline_at: i64 = 50_000;

        // 105 pre-compaction outbox messages (at < baseline_at) + 10 post-compaction messages (at >= baseline_at).
        let mut mutations = Vec::with_capacity(116);
        for seq in 1..=115u64 {
            let at = if seq <= 105 {
                10_000 + seq as i64
            } else {
                baseline_at + (seq - 105) as i64 * 100
            };
            let msg = BakaMessage {
                worker_result: None,
                sequence: seq,
                message_id: format!("m-{seq}"),
                index: 0,
                text: format!("Outbox #{seq}"),
                attachments: Vec::new(),
                choices: None,
                at,
                turn_id: Some(format!("turn-{seq}")),
                discovery: None,
                handoff: None,
                reply_to_message_id: None,
            };
            mutations.push(Mutation {
                key: message_key(session, seq),
                expected_revision: None,
                data: Data::Present(serde_json::to_value(msg).unwrap()),
            });
        }
        mutations.push(Mutation {
            key: head_key(session),
            expected_revision: None,
            data: Data::Present(
                serde_json::to_value(Head {
                    through: 115,
                    ..Head::default()
                })
                .unwrap(),
            ),
        });
        storage.batch(mutations).await.unwrap();

        // After compaction, outbox_floor starts at 0 with since_at = Some(baseline_at).
        // Must skip all 105 pre-compaction entries and return the 10 post-compaction entries (106..=115).
        let post = baka
            .messages_after(session, 0, Some(baseline_at), 100)
            .await
            .unwrap();
        assert_eq!(post.len(), 10);
        assert_eq!(post.first().unwrap().sequence, 106);
        assert_eq!(post.last().unwrap().sequence, 115);

        // Next incremental call from outbox_through = 110 returns only 111..=115.
        let delta = baka
            .messages_after(session, 110, Some(baseline_at), 100)
            .await
            .unwrap();
        assert_eq!(
            delta.iter().map(|m| m.sequence).collect::<Vec<_>>(),
            vec![111, 112, 113, 114, 115]
        );
    }

    #[tokio::test]
    async fn local_direct_handoff_keeps_the_result_and_only_wakes_for_the_next_run() {
        check_local_handoff(false).await;
    }

    #[tokio::test]
    async fn local_direct_handoff_does_not_replay_a_result_read_during_takeover() {
        check_local_handoff(true).await;
    }

    async fn check_local_handoff(read_during_takeover: bool) {
        use super::settings_test_support::{
            Boundary, Script, last_baka_user, last_user, mock_ai, reply, tool_call,
        };
        use serde_json::json;
        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            let user = last_baka_user(&req);
            let input = match user {
                "check release" => return reply("release ready"),
                "check build" => return reply("next build passed"),
                wake if wake.contains(r#""kind":"baka_worker""#) => wake,
                _ => last_user(&req),
            };
            script.outputs.lock().await.push(input.to_owned());
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        fx.owner.stop_baka_wake().await;
        let baka = open_baka_on(&fx).await;
        let run = async |session: &str, message: &str| {
            let sent = fx
                .send(session, json!({"message":message,"backend":fx.backend()}))
                .await;
            fx.wait_done(session, &sent).await;
            fx.wait_idle(session).await;
        };
        run(&baka, "start").await;
        let worker = fx.create_session_with_tools("release", &[]).await;
        let change = "changeBakaWorkItem";
        let mode = if read_during_takeover {
            "delegated"
        } else {
            "direct"
        };
        fx.mutate(
            change,
            json!({"kind":"adopt","sessionId":worker,"mode":mode}),
        )
        .await;
        run(&worker, "check release").await;
        if read_during_takeover {
            fx.mutate(
                change,
                json!({"kind":"set_mode","id":worker,"mode":"direct"}),
            )
            .await;
            run(&baka, "status").await;
            assert_eq!(script.count("release ready").await, 1);
        }
        let queue = fx.owner.durable.queue();
        let before = queue.revision(baka.clone()).await.unwrap();
        fx.mutate(
            change,
            json!({"kind":"set_mode","id":worker,"mode":"delegated"}),
        )
        .await;
        assert_eq!(
            fx.query("bakaWorkItems", json!({})).await["items"][0]["bucket"],
            "done"
        );
        fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), before);

        run(&baka, "status").await;
        assert_eq!(
            script.count("release ready").await,
            1,
            "{:?}",
            script.all().await
        );
        run(&worker, "check build").await;
        for _ in 0..2 {
            fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
            fx.wait_idle(&baka).await;
        }
        let inputs = script.all().await;
        assert_eq!(
            script.count(r#""kind":"baka_worker""#).await,
            1,
            "{inputs:?}"
        );
        assert_eq!(script.count("next build passed").await, 1, "{inputs:?}");
        assert_eq!(script.count("release ready").await, 1, "{inputs:?}");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn work_items_adopt_direct_and_detach_return_facts_once() {
        use super::settings_test_support::{
            Boundary, Script, last_user, mock_ai, reply, tool_call,
        };
        use serde_json::json;
        let (script, started, release) = Script::new();
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            let text = last_user(&req);
            if text == "check release" {
                script.pause().await;
                return reply("release ready");
            }
            script
                .outputs
                .lock()
                .await
                .push(req.messages.last().unwrap().text.clone());
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let baka = open_baka_on(&fx).await;
        let user = fx.create_session_with_tools("ordinary", &[]).await;
        let change = "changeBakaWorkItem";
        let read = "bakaWorkItems";
        let init = send_baka(&fx, &baka, "start").await;
        fx.wait_done(&baka, &init).await;
        let initial = fx.query("observe", json!({"sessionId":baka})).await;
        let request = fx.request();
        let mut subscription = request
            .subscribe(
                "agent",
                0,
                "watchBakaWorkItems".into(),
                json!({}),
                Default::default(),
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(subscription.recv().await.unwrap()["items"], json!([]));
        let adopted = fx
            .mutate(
                change,
                json!({"kind":"adopt","sessionId":user,"mode":"direct"}),
            )
            .await;
        let root = fx.root.root_id();
        assert_eq!(adopted["id"], format!("maka://root/{root}/session/{user}"));
        let snapshot = fx.query(read, json!({})).await;
        assert_eq!(subscription.recv().await.unwrap(), snapshot);
        assert_eq!(snapshot["items"][0]["id"], adopted["id"]);
        assert_eq!(snapshot["items"][0]["members"][0]["rootId"], root);
        assert_eq!(snapshot["items"][0]["members"][0]["sessionId"], user);
        assert_eq!(snapshot["items"][0]["members"][0]["adopted"], true);
        assert_eq!(snapshot["items"][0]["mode"], "direct");
        assert_eq!(snapshot["items"][0]["bucket"], "done");
        let sent = fx.send(&user, json!("check release")).await;
        started.await.unwrap();
        assert_eq!(
            subscription.recv().await.unwrap()["items"][0]["bucket"],
            "in_progress"
        );
        drop(subscription);
        drop(request);
        assert_eq!(
            fx.query(read, json!({})).await["items"][0]["bucket"],
            "in_progress"
        );
        release.send(()).unwrap();
        fx.wait_done(&user, &sent).await;
        fx.owner.run_baka_wake_pass().await.unwrap();
        assert_eq!(
            fx.query("observe", json!({"sessionId":baka})).await["latestRunId"],
            initial["latestRunId"]
        );
        assert_eq!(
            fx.query(read, json!({})).await["items"][0]["bucket"],
            "done"
        );
        for message in ["status", "anything else"] {
            let sent = send_baka(&fx, &baka, message).await;
            fx.wait_done(&baka, &sent).await;
        }
        let notes = script.all().await;
        assert_eq!(notes.len(), 3, "{notes:?}");
        let notes = &notes[1..];
        assert!(
            notes[0].contains("<work_facts_delta>")
                && notes[0].contains("check release")
                && notes[0].contains("release ready"),
            "{notes:?}"
        );
        assert!(
            notes[1].contains("anything else") && !notes[1].contains("<work_facts_delta>"),
            "{notes:?}"
        );
        let before = fx.query("observe", json!({"sessionId":baka})).await;
        fx.mutate(
            change,
            json!({"kind":"set_mode","id":user,"mode":"delegated"}),
        )
        .await;
        fx.owner.run_baka_wake_pass().await.unwrap();
        fx.wait_idle(&baka).await;
        assert_eq!(
            fx.query("observe", json!({"sessionId":baka})).await["latestRunId"],
            before["latestRunId"]
        );
        let sent = send_baka(&fx, &baka, "mode change").await;
        fx.wait_done(&baka, &sent).await;
        let notes = script.all().await;
        let handoff = notes.last().unwrap();
        assert!(
            handoff.contains("delegated") && !handoff.contains("release ready"),
            "{notes:?}"
        );
        fx.mutate(change, json!({"kind":"set_mode","id":user,"mode":"direct"}))
            .await;
        let direct = fx.query(read, json!({})).await;
        assert_eq!(direct["items"][0]["bucket"], "done");
        assert_eq!(direct["items"][0]["members"][0]["archived"], false);
        let sent = fx.send(&user, json!("check release")).await;
        fx.wait_done(&user, &sent).await;
        assert_eq!(
            fx.query(read, json!({})).await["items"][0]["bucket"],
            "done"
        );
        fx.mutate(change, json!({"kind":"detach","sessionId":user}))
            .await;
        assert_eq!(fx.query(read, json!({})).await["items"], json!([]));
        let observed = fx.query("observe", json!({"sessionId":user})).await;
        assert_eq!(observed["session"]["title"], "ordinary");
        assert_eq!(observed["session"]["parentSessionId"], Value::Null);
        assert_eq!(observed["session"]["archived"], false);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn work_items_persist_once_at_admission_even_on_failure_and_cancellation() {
        use super::settings_test_support::{
            Boundary, MODEL, Script, last_baka_user, mock_ai, reply, tool_call,
        };
        use maka_agent_facts::{
            durable::Trigger,
            input::{DeliveredMessage, RunInput},
            message::MessageOrigin,
        };
        use maka_mock_ai::{HttpErrorSpec, NormalizedRole, TurnPlan};
        use serde_json::json;

        let (script, started, release) = Script::new();
        let (record, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let mock = mock_ai(script, move |script, req, n| {
            let record = record.clone();
            async move {
                if req.system_text.iter().chain(req.messages.iter().map(|m| &m.text))
                    .any(|text| text.contains("COMPACT_CHOICE_HISTORY"))
                {
                    return reply("Release discussion summarized.");
                }
                let user = last_baka_user(&req).to_owned();
                if user.starts_with("worker input") {
                    return reply("worker reply");
                }
                record.send(req.messages).unwrap();
                if user.contains("reject request") {
                    return Some(TurnPlan::http_error(HttpErrorSpec::new(
                        400,
                        "invalid_request_error",
                        "rejected",
                    )));
                }
                if user.contains("cancel request") {
                    return Some(TurnPlan::stall());
                }
                if user.contains("hold request") {
                    script.pause().await;
                    return tool_call(format!("sleep-{n}"), SLEEP, json!({"reply": {
                        "messageId": "release",
                        "messages": [{"text":"Release?", "choices":{
                            "id":"publish", "prompt":"Ready?", "options":[{"id":"yes","label":"Yes"}]
                        }}]
                    }}));
                }
                tool_call(format!("sleep-{n}"), SLEEP, json!({}))
            }
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let baka = open_baka_on(&fx).await;
        let worker = fx.create_session_with_tools("ordinary", &[]).await;
        let mut history = Vec::new();
        let mut check = async |sent: &Value,
                               text: &str,
                               update: Option<&str>,
                               choices: Option<&[BakaOpenChoice]>| {
            let messages =
                tokio::time::timeout(std::time::Duration::from_secs(15), requests.recv())
                    .await
                    .unwrap()
                    .unwrap();
            let run = fx.owner.latest_session_run(&baka).await.unwrap().unwrap();
            let RunInput::Message {
                content,
                source_messages,
                ..
            } = fx
                .owner
                .run_content(run.run, &run.spec.input)
                .await
                .unwrap()
            else {
                panic!("expected message input");
            };
            let id = sent["messageId"].as_str().unwrap();
            assert_eq!(
                run.spec.trigger,
                Trigger::Message {
                    message_id: id.into()
                }
            );
            assert_eq!(content.text, text);
            assert_eq!(source_messages.len(), 1);
            assert_eq!(source_messages[0].unprepared_content.text, text);
            let source = &source_messages[0].message;
            assert_eq!(source.message_id, id);
            assert_eq!(source.content, content);
            assert_eq!(source.origin, None);

            if text == "after compaction" {
                assert!(
                    messages
                        .iter()
                        .any(|m| m.text.contains("Release discussion summarized."))
                );
                history.clear();
            }
            let start = history.len();
            history.push(format!("[userMessageId: {id}]\n{text}"));
            if update.is_some() || choices.is_some() {
                let reference = run.spec.work_facts_delta.as_ref().expect("admitted facts");
                let delta: DeliveredMessage =
                    fx.owner.run_content(run.run, reference).await.unwrap();
                delta.validate().unwrap();
                assert_ne!(delta.message_id, id);
                assert_eq!(delta.origin, Some(MessageOrigin::WorkFactsDelta {}));
                let mut lines = delta.content.text.split('\n');
                if let Some(expected) = update {
                    assert_eq!(lines.next(), Some("<work_facts_delta>"));
                    let facts: Vec<Value> = serde_json::from_str(lines.next().unwrap()).unwrap();
                    assert_eq!(lines.next(), Some("</work_facts_delta>"));
                    assert_eq!(facts.len(), 1);
                    assert_eq!(facts[0]["rootId"], fx.root.root_id());
                    assert_eq!(facts[0]["sessionId"], worker);
                    assert_eq!(facts[0]["user"], expected);
                    assert_eq!(facts[0]["summary"], "worker reply");
                }
                if let Some(expected) = choices {
                    assert_eq!(lines.next(), Some("<open_choices>"));
                    let cards: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
                    assert_eq!(cards, json!(expected));
                    assert_eq!(lines.next(), Some("</open_choices>"));
                    if text == "next" {
                        let receipt = messages
                            .iter()
                            .rev()
                            .find(|m| m.role == NormalizedRole::Tool)
                            .expect("sleep receipt in history");
                        super::settings_test_support::assert_choice_receipt(
                            &receipt.text,
                            "publish",
                            expected[0].sequence,
                        );
                    }
                }
                assert_eq!(lines.next(), None);
                history.push(format!(
                    "{}{{\"kind\":\"work_facts_delta\"}}]\n{}",
                    MessageOrigin::prompt_header_prefix(run.spec.language),
                    delta.content.text
                ));
            } else {
                assert_eq!(run.spec.work_facts_delta, None);
            }
            let mut tail = messages.iter().rev();
            for expected in history[start..].iter().rev() {
                assert_eq!(&tail.next().unwrap().text, expected);
            }
            let actual: Vec<_> = messages
                .iter()
                .filter(|m| m.role == NormalizedRole::User)
                .map(|m| m.text.as_str())
                .filter(|s| {
                    s.starts_with("[userMessageId: ")
                        || s.contains("<work_facts_delta>")
                        || s.contains("<open_choices>")
                })
                .collect();
            assert_eq!(actual, history);
        };
        fx.mutate(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":worker,"mode":"direct"}),
        )
        .await;
        let sent = fx.send(&worker, json!("worker input A")).await;
        fx.wait_done(&worker, &sent).await;
        let rejected = send_baka(&fx, &baka, "reject request").await;
        check(&rejected, "reject request", Some("worker input A"), None).await;
        fx.wait_idle(&baka).await;
        assert_eq!(
            fx.query("observe", json!({"sessionId":baka})).await["session"]["lastRunTerminal"],
            "failed"
        );
        let sent = fx.send(&worker, json!("worker input B")).await;
        fx.wait_done(&worker, &sent).await;
        let cancelled = send_baka(&fx, &baka, "cancel request").await;
        check(&cancelled, "cancel request", Some("worker input B"), None).await;
        let observed = fx.query("observe", json!({"sessionId":baka})).await;
        let stopped = fx
            .mutate(
                "stop",
                json!({"sessionId":baka,"runId":observed["latestRunId"]}),
            )
            .await;
        assert_eq!(stopped["requested"], true);
        fx.wait_idle(&baka).await;
        assert_eq!(
            fx.query("observe", json!({"sessionId":baka})).await["session"]["lastRunTerminal"],
            "cancelled"
        );
        let sent = send_baka(&fx, &baka, "hold request").await;
        tokio::time::timeout(std::time::Duration::from_secs(15), started)
            .await
            .unwrap()
            .unwrap();
        check(&sent, "hold request", None, None).await;
        let during = fx.send(&worker, json!("worker input C")).await;
        fx.wait_done(&worker, &during).await;
        release.send(()).unwrap();
        fx.wait_done(&baka, &sent).await;
        let choices = fx.owner.baka.read_open_choices(&baka).await.unwrap();
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].choices.id, "publish");
        assert_eq!(choices[0].choices.prompt, "Ready?");
        let sequence = choices[0].sequence;
        let next = send_baka(&fx, &baka, "next").await;
        fx.wait_done(&baka, &next).await;
        check(&next, "next", Some("worker input C"), Some(&choices)).await;
        let unchanged = send_baka(&fx, &baka, "still open").await;
        fx.wait_done(&baka, &unchanged).await;
        check(&unchanged, "still open", None, None).await;

        let compacted = fx
            .mutate(
                "compact",
                json!({
                    "sessionId": baka,
                    "model": {"connectionId": fx.connection_id, "modelId": MODEL},
                    "thinkingLevel": null,
                    "prompt": "COMPACT_CHOICE_HISTORY"
                }),
            )
            .await;
        assert_eq!(compacted["kind"], "started", "{compacted}");
        fx.wait_idle(&baka).await;
        let after = send_baka(&fx, &baka, "after compaction").await;
        fx.wait_done(&baka, &after).await;
        check(&after, "after compaction", None, Some(&choices)).await;
        let resumed = send_baka(&fx, &baka, "still waiting").await;
        fx.wait_done(&baka, &resumed).await;
        check(&resumed, "still waiting", None, None).await;
        fx.mutate(
            "dismissBakaChoice",
            json!({"sessionId":baka,"sequence":sequence,"choiceId":"publish"}),
        )
        .await;
        let caught_up = send_baka(&fx, &baka, "caught up").await;
        fx.wait_done(&baka, &caught_up).await;
        check(&caught_up, "caught up", None, Some(&[])).await;
        let empty = send_baka(&fx, &baka, "still closed").await;
        fx.wait_done(&baka, &empty).await;
        check(&empty, "still closed", None, None).await;
        assert!(requests.try_recv().is_err());
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn direct_worker_attention_stays_in_needs_you_without_waking_baka() {
        use super::settings_test_support::{
            Boundary, Script, last_tool, mock_ai, reply, tool_call,
        };
        use maka_mock_ai::{HttpErrorSpec, TurnPlan};
        use serde_json::json;

        for (state, on_complete) in [
            ("failed", None),
            ("failed", Some("none")),
            ("waiting", None),
            ("waiting", Some("none")),
        ] {
            let (script, started, release) = Script::new();
            let mock = mock_ai(script, move |script, req, n| async move {
                if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                    if last_tool(&req).is_some() {
                        return reply("done");
                    }
                    script.pause().await;
                    if state == "waiting" {
                        return tool_call("read".into(), "NeedsApproval", json!({}));
                    }
                    return Some(TurnPlan::http_error(HttpErrorSpec::new(
                        400,
                        "invalid_request_error",
                        "rejected",
                    )));
                }
                match n {
                    0 => tool_call(
                        "create".into(),
                        "SessionCreate",
                        json!({"title":"Review","workMode":"direct","tools":["NeedsApproval"]}),
                    ),
                    1 => {
                        let created: Value =
                            serde_json::from_str(last_tool(&req).unwrap()).unwrap();
                        assert_eq!(created["kind"], "created", "{created}");
                        let mut input = json!({
                            "sessionId":created["session"]["id"],
                            "message":"Review the release notes"
                        });
                        if let Some(mode) = on_complete {
                            input["onComplete"] = json!(mode);
                        }
                        tool_call("send".into(), "SessionSend", input)
                    }
                    _ => tool_call(format!("sleep-{n}"), SLEEP, json!({})),
                }
            })
            .await;
            let fx = Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, None).await;
            let baka = open_baka_on(&fx).await;
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                let sent = send_baka(&fx, &baka, "hand off the review").await;
                fx.wait_done(&baka, &sent).await;
                started.await.unwrap();
                let snapshot = fx.query("bakaWorkItems", json!({})).await;
                let task = &snapshot["items"][0];
                let worker = task["members"][0]["sessionId"].as_str().unwrap();
                let root = &fx.owner.data_source.state_domain;
                assert_eq!(task["id"], format!("maka://root/{root}/session/{worker}"));
                let caller = json!({"sessionId":baka});
                let before = fx.query("queue", caller.clone()).await;
                let initial = fx.query("observe", caller.clone()).await;
                release.send(()).unwrap();
                let approval = if state == "waiting" {
                    Some(fx.pending_request(worker, "service_approval").await)
                } else {
                    fx.wait_idle(worker).await;
                    None
                };
                fx.owner
                    .run_completion_delivery_pass()
                    .await
                    .unwrap()
                    .unwrap();
                fx.owner.run_baka_wake_pass().await.unwrap().unwrap();
                let items = fx.query("bakaWorkItems", json!({})).await;
                let item = &items["items"][0];
                assert_eq!(item["mode"], "direct");
                assert_eq!(item["bucket"], "needs_you", "{item}");
                assert_eq!(item["members"][0]["sessionId"], worker);
                assert_eq!(item["members"][0][state], true, "{item}");
                assert_eq!(
                    fx.query("queue", caller.clone()).await,
                    before,
                    "{state}, onComplete={on_complete:?}"
                );
                assert_eq!(
                    fx.query("observe", caller).await["latestRunId"],
                    initial["latestRunId"]
                );
                if let Some(request) = approval {
                    fx.respond(worker, &request, "deny").await;
                    fx.wait_idle(worker).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("direct worker {state}, onComplete={on_complete:?}"));
            fx.shutdown().await;
        }
    }

    async fn notify_caller_fixture(
        script: Arc<super::settings_test_support::Script>,
    ) -> super::settings_test_support::Boundary {
        use super::settings_test_support::{Boundary, mock_ai, reply, tool_call};
        use serde_json::json;
        let mock = mock_ai(script, |script, req, n| async move {
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                script.pause().await;
                return reply("finished delegated work");
            }
            if let Some(id) = script.target.lock().await.take() {
                return tool_call(
                    format!("send-{n}"),
                    "SessionSend",
                    json!({"sessionId":id,"message":"check stock"}),
                );
            }
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        })
        .await;
        Boundary::open(mock, true).await
    }

    #[tokio::test]
    async fn work_items_detach_before_worker_finishes_only_suppresses_the_managed_send() {
        check_delayed_notify_caller(false).await;
    }

    #[tokio::test]
    async fn local_direct_handoff_suppresses_delayed_notify_caller() {
        check_delayed_notify_caller(true).await;
    }

    async fn check_delayed_notify_caller(hand_back: bool) {
        use super::settings_test_support::Script;
        use crate::owner::completions::finished_run_identity;
        use maka_agent_state::queue::RequestId;
        use serde_json::json;

        let (script, started, release) = Script::new();
        let fx = notify_caller_fixture(script.clone()).await;
        let baka = open_baka_on(&fx).await;
        let worker = fx.create_session_with_tools("inventory", &[]).await;
        let ordinary = fx.create_session_with_tools("ordinary", &[]).await;
        let gate = fx.owner.producer_gate.lock().await;
        let dispatch = async |target: &str| {
            *script.target.lock().await = Some(target.into());
            let sent = send_baka(&fx, &baka, "delegate").await;
            fx.wait_done(&baka, &sent).await;
            let registrations = fx
                .owner
                .store
                .message_completions_for_recipient(&fx.owner.prefix, target, &baka, None)
                .await
                .unwrap();
            assert_eq!(registrations.entries.len(), 1, "{:?}", script.all().await);
            json!({"messageId":registrations.entries[0].message_id})
        };
        let queue = fx.owner.durable.queue();
        let receipt = async |target: &str| {
            let run = fx
                .owner
                .durable
                .latest_run(target.to_owned())
                .await
                .unwrap()
                .unwrap();
            RequestId(finished_run_identity(target, run))
        };
        fx.mutate(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":worker}),
        )
        .await;
        let sent = dispatch(&worker).await;
        tokio::time::timeout(std::time::Duration::from_secs(15), started)
            .await
            .unwrap()
            .unwrap();
        let change = "changeBakaWorkItem";
        let takeover = if hand_back {
            json!({"kind":"set_mode","id":worker,"mode":"direct"})
        } else {
            json!({"kind":"detach","sessionId":worker})
        };
        fx.mutate(change, takeover).await;
        let before = queue.revision(baka.clone()).await.unwrap();
        release.send(()).unwrap();
        fx.wait_done(&worker, &sent).await;
        if hand_back {
            fx.mutate(
                change,
                json!({"kind":"set_mode","id":worker,"mode":"delegated"}),
            )
            .await;
        }
        fx.owner.deliver_completions_at(now()).await.unwrap();
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), before);
        assert!(
            queue
                .entry(baka.clone(), receipt(&worker).await)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            !fx.owner
                .store
                .has_message_completions(&fx.owner.prefix, &worker, &baka)
                .await
                .unwrap()
        );

        for target in [&worker, &ordinary] {
            let sent = dispatch(target).await;
            fx.wait_done(target, &sent).await;
        }
        fx.owner.deliver_completions_at(now()).await.unwrap();
        for target in [&worker, &ordinary] {
            assert!(
                queue
                    .entry(baka.clone(), receipt(target).await)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        drop(gate);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn work_items_direct_suppresses_in_flight_notify_caller() {
        check_in_flight_notify_caller(true).await;
    }

    #[tokio::test]
    async fn worker_delivery_progress_does_not_retire_a_concurrent_review() {
        check_in_flight_notify_caller(false).await;
    }

    async fn check_in_flight_notify_caller(takeover: bool) {
        use super::settings_test_support::Script;
        use crate::owner::completions::{BEFORE_COMPLETION_ENQUEUE, finished_run_identity};
        use maka_agent_state::queue::RequestId;
        use serde_json::json;

        let script = Arc::new(Script::default());
        let fx = notify_caller_fixture(script.clone()).await;
        let baka = open_baka_on(&fx).await;
        let worker = fx.create_session_with_tools("inventory", &[]).await;
        let gate = fx.owner.producer_gate.lock().await;
        fx.mutate(
            "changeBakaWorkItem",
            json!({"kind":"adopt","sessionId":worker}),
        )
        .await;
        *script.target.lock().await = Some(worker.clone());
        let sent = send_baka(&fx, &baka, "delegate").await;
        fx.wait_done(&baka, &sent).await;
        let subscriptions = fx
            .owner
            .store
            .message_completions_for_recipient(&fx.owner.prefix, &worker, &baka, None)
            .await
            .unwrap();
        assert_eq!(subscriptions.entries.len(), 1, "{:?}", script.all().await);
        fx.wait_done(
            &worker,
            &json!({"messageId":subscriptions.entries[0].message_id}),
        )
        .await;
        let run = fx
            .owner
            .durable
            .latest_run(worker.clone())
            .await
            .unwrap()
            .unwrap();
        let queue = fx.owner.durable.queue();
        let before = queue.revision(baka.clone()).await.unwrap();
        let (pause, started, release) = Script::new();
        let delivery =
            BEFORE_COMPLETION_ENQUEUE.scope(pause, fx.owner.deliver_completions_at(now()));
        let switch = async {
            tokio::time::timeout(std::time::Duration::from_secs(15), started)
                .await
                .unwrap()
                .unwrap();
            if takeover {
                fx.mutate(
                    "changeBakaWorkItem",
                    json!({"kind":"set_mode","id":worker,"mode":"direct"}),
                )
                .await;
            } else {
                // Another run published directly while the review was being prepared.
                fx.owner
                    .baka
                    .mark_completion(&worker, maka_agent_facts::durable::RunId::new(), true, None)
                    .await
                    .unwrap();
            }
            release.send(()).unwrap();
        };
        let (delivered, ()) = tokio::join!(delivery, switch);
        delivered.unwrap();
        assert_eq!(queue.revision(baka.clone()).await.unwrap(), before);
        if !takeover {
            assert!(
                fx.owner
                    .store
                    .has_message_completions(&fx.owner.prefix, &worker, &baka)
                    .await
                    .unwrap()
            );
            fx.owner.deliver_completions_at(now()).await.unwrap();
        }
        assert_eq!(
            queue
                .entry(baka.clone(), RequestId(finished_run_identity(&worker, run)))
                .await
                .unwrap()
                .is_none(),
            takeover
        );
        assert!(
            !fx.owner
                .store
                .has_message_completions(&fx.owner.prefix, &worker, &baka)
                .await
                .unwrap()
        );
        drop(gate);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn work_items_only_report_the_worker_readopted_in_flight() {
        use super::settings_test_support::{Boundary, Script, mock_ai, reply, tool_call};
        use serde_json::json;

        let (script, started, release) = Script::new();
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                return reply("done");
            }
            script
                .outputs
                .lock()
                .await
                .push(req.messages.last().unwrap().text.clone());
            script.pause().await;
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let baka = open_baka_on(&fx).await;
        let a = fx.create_session_with_tools("first", &[]).await;
        let b = fx.create_session_with_tools("second", &[]).await;
        let change = "changeBakaWorkItem";
        for (worker, text) in [(&a, "alpha facts"), (&b, "beta facts")] {
            fx.mutate(
                change,
                json!({"kind":"adopt","sessionId":worker,"mode":"direct"}),
            )
            .await;
            let sent = fx.send(worker, json!(text)).await;
            fx.wait_done(worker, &sent).await;
        }
        let sent = send_baka(&fx, &baka, "both workers").await;
        tokio::time::timeout(std::time::Duration::from_secs(15), started)
            .await
            .unwrap()
            .unwrap();
        fx.mutate(change, json!({"kind":"detach","sessionId":b}))
            .await;
        let during = fx.send(&b, json!("detached input")).await;
        fx.wait_done(&b, &during).await;
        fx.mutate(
            change,
            json!({"kind":"adopt","sessionId":b,"mode":"direct"}),
        )
        .await;
        release.send(()).unwrap();
        fx.wait_done(&baka, &sent).await;
        let check = send_baka(&fx, &baka, "after handoff").await;
        fx.wait_done(&baka, &check).await;
        let notes = script.all().await;
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].contains("alpha facts") && notes[0].contains("beta facts"),
            "{notes:?}"
        );
        assert!(
            notes[1].contains("<work_facts_delta>") && notes[1].contains(&b),
            "{notes:?}"
        );
        assert!(
            !notes[1].contains(&a)
                && !notes[1].contains("alpha facts")
                && !notes[1].contains("beta facts")
                && !notes[1].contains("detached input"),
            "{notes:?}"
        );
        fx.shutdown().await;
    }

    async fn continue_report(
        fx: &super::settings_test_support::Boundary,
        baka: &str,
        source: maka_agent_state::fold::RunView,
    ) {
        use super::settings_test_support::MODEL;
        use serde_json::json;
        fx.owner.run_baka_wake_pass().await.unwrap();
        let tasks = fx.owner.baka_work_items().await.unwrap();
        assert_eq!(tasks.items[0].bucket, WorkBucket::InProgress);
        assert!(!tasks.items[0].members[0].archived);
        let worker = &tasks.items[0].members[0].session_id;
        let original_run = fx.owner.durable.latest_run(worker.clone()).await.unwrap();
        let continued = fx.mutate(
            "continueRun",
            json!({
                "sessionId": baka,
                "sourceRunId": source.run,
                "sourceHighWater": source.revision,
                "model": {"connectionId": fx.connection_id, "modelId": MODEL, "serviceTier": null},
                "thinkingLevel": null
            }),
        ).await;
        assert_eq!(continued["kind"], "started", "{continued}");
        fx.wait_idle(baka).await;
        let recipient = fx.owner.latest_session_run(baka).await.unwrap().unwrap();
        assert_eq!(
            recipient.terminal,
            Some(maka_agent_facts::durable::Terminal::Completed)
        );
        assert_eq!(
            original_run,
            fx.owner.durable.latest_run(worker.clone()).await.unwrap()
        );
        fx.owner.run_baka_wake_pass().await.unwrap();
        let tasks = fx.owner.baka_work_items().await.unwrap();
        assert_eq!(tasks.items[0].bucket, WorkBucket::Done);
        assert!(!tasks.items[0].members[0].archived);
        let observed = fx.query("observe", json!({"sessionId": worker})).await;
        assert_eq!(observed["session"]["archived"], false);
        assert_eq!(observed["session"]["hasUnread"], false);
    }

    #[tokio::test]
    async fn continuing_failed_report_processing_settles_its_worker() {
        use super::settings_test_support::{
            Boundary, Script, last_baka_user, mock_ai, reply, tool_call,
        };
        use maka_mock_ai::{HttpErrorSpec, TurnPlan};
        use serde_json::json;
        let (script, receiving, fail) = Script::new();
        let mock = mock_ai(script, |script, req, n| async move {
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                return reply("worker finished");
            }
            if n == 0 {
                return tool_call("spawn".into(), "SessionCreate", json!({"title":"Release"}));
            }
            if last_baka_user(&req).contains(r#""kind":"baka_worker""#)
                && script
                    .target
                    .lock()
                    .await
                    .replace("received".into())
                    .is_none()
            {
                script.pause().await;
                return Some(TurnPlan::http_error(HttpErrorSpec::new(
                    400,
                    "invalid_request_error",
                    "report processing failed",
                )));
            }
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        fx.owner.stop_baka_wake().await;
        let baka = open_baka_on(&fx).await;
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            let sent = send_baka(&fx, &baka, "prepare release").await;
            fx.wait_done(&baka, &sent).await;
            let tasks = fx.owner.baka_work_items().await.unwrap();
            let worker = &tasks.items[0].members[0].session_id;
            let sent = fx.send(worker, json!("release")).await;
            fx.wait_done(worker, &sent).await;
            fx.wait_idle(worker).await;
            fx.owner.run_baka_wake_pass().await.unwrap();
            receiving.await.unwrap();
            fail.send(()).unwrap();
            fx.wait_idle(&baka).await;
            let source = fx.owner.latest_session_run(&baka).await.unwrap().unwrap();
            assert_eq!(
                source.terminal,
                Some(maka_agent_facts::durable::Terminal::Failed)
            );
            continue_report(&fx, &baka, source).await;
        })
        .await
        .unwrap();
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn reading_worker_tail_keeps_the_worker_available_for_same_turn_followup() {
        read_worker_tail(false).await;
    }

    #[tokio::test]
    async fn cancelling_after_reading_worker_tail_keeps_the_report_pending() {
        read_worker_tail(true).await;
    }

    async fn read_worker_tail(cancel: bool) {
        use super::settings_test_support::{
            Boundary, Script, last_tool, mock_ai, reply, tool_call,
        };
        use maka_agent_state::queue::MessageResolution;
        use serde_json::json;
        let (script, after_read, followup) = Script::new();
        let (worker_ready, waiting, read) = Script::new();
        let mock = mock_ai(script.clone(), move |script, req, n| {
            let worker_ready = worker_ready.clone();
            async move {
                if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                    return reply("stage complete");
                }
                let Some(last) = req.messages.last().and_then(|m| m.tool_call_id.as_deref()) else {
                    if n != 0 {
                        return tool_call(format!("sleep-{n}"), SLEEP, json!({}));
                    }
                    return tool_call("spawn".into(), "SessionCreate", json!({"title":"Release"}));
                };
                match last {
                    "spawn" => {
                        let created: Value = serde_json::from_str(last_tool(&req).unwrap()).unwrap();
                        let id = created["session"]["id"].as_str().unwrap().to_owned();
                        *script.target.lock().await = Some(id.clone());
                        tool_call("first".into(), "SessionSend", json!({"sessionId":id,"message":"stage one"}))
                    }
                    "first" => {
                        assert!(last_tool(&req).unwrap().contains("registered"));
                        worker_ready.pause().await;
                        tool_call("read".into(), "SessionRead", json!({"sessionId":script.target.lock().await.clone()}))
                    }
                    "read" => {
                        assert!(last_tool(&req).unwrap().contains("stage complete"), "{:?}",last_tool(&req));
                        script.pause().await;
                        if cancel {
                            return tool_call(format!("sleep-{n}"), SLEEP, json!({}));
                        }
                        tool_call("second".into(), "SessionSend", json!({"sessionId":script.target.lock().await.clone(),"message":"stage two"}))
                    }
                    _ => tool_call(format!("sleep-{n}"), SLEEP, json!({})),
                }
            }
        }).await;
        let fx = Boundary::open(mock, true).await;
        fx.owner.stop_baka_wake().await;
        let baka = open_baka_on(&fx).await;
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            let sent = send_baka(&fx, &baka, "release").await;
            waiting.await.unwrap();
            let worker = script.target.lock().await.clone().unwrap();
            fx.wait_idle(&worker).await;
            read.send(()).unwrap();
            after_read.await.unwrap();
            let run = fx
                .owner
                .durable
                .latest_run(worker.clone())
                .await
                .unwrap()
                .unwrap();
            let identity = maka_agent_facts::message::finished_run_identity(&worker, run);
            assert_eq!(
                fx.owner
                    .durable
                    .queue()
                    .resolve_message(baka.clone(), format!("m_{identity}"))
                    .await
                    .unwrap(),
                MessageResolution::Cancelled
            );
            fx.owner.run_baka_wake_pass().await.unwrap();
            let task = fx.query("bakaWorkItems", json!({})).await;
            assert_eq!(task["items"][0]["bucket"], "in_progress");
            assert_eq!(task["items"][0]["members"][0]["archived"], false);
            if cancel {
                let observed = fx.query("observe", json!({"sessionId":baka})).await;
                let stopped = fx
                    .mutate(
                        "stop",
                        json!({"sessionId":baka,"runId":observed["latestRunId"]}),
                    )
                    .await;
                assert_eq!(stopped["requested"], true);
                let _ = followup.send(());
                fx.wait_idle(&baka).await;
                let source = fx.owner.latest_session_run(&baka).await.unwrap().unwrap();
                assert_eq!(
                    source.terminal,
                    Some(maka_agent_facts::durable::Terminal::Cancelled)
                );
                let unrelated = send_baka(&fx, &baka, "new topic").await;
                fx.wait_done(&baka, &unrelated).await;
                fx.owner
                    .durable
                    .queue()
                    .rebuild(baka.clone())
                    .await
                    .unwrap();
                continue_report(&fx, &baka, source).await;
                return;
            }
            followup.send(()).unwrap();
            fx.wait_done(&baka, &sent).await;
            fx.wait_idle(&worker).await;
            let history = fx
                .query(
                    "history",
                    json!({"sessionId":worker,"position":{"kind":"tail"}}),
                )
                .await;
            assert!(
                history["chunks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["role"] == "user"
                        && r["text"].as_str().is_some_and(|t| t.contains("stage two"))),
                "{history}"
            );
        })
        .await
        .unwrap();
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn stopped_worker_with_held_input_does_not_block_another_workers_wake() {
        use super::settings_test_support::{
            Boundary, Script, last_baka_user, last_tool, mock_ai, reply, tool_call,
        };
        use serde_json::json;
        let (script, running, release) = Script::new();
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            let user = last_baka_user(&req);
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                if user.contains("hold this worker") {
                    script.pause().await;
                }
                return reply("finished");
            }
            if last_tool(&req).is_none() {
                if user.contains("create worker") {
                    return tool_call(format!("create-{n}"),"SessionCreate",json!({"title":"Release"}));
                }
                if user.contains("queue more") {
                    return tool_call(format!("enqueue-{n}"),"SessionSend",json!({"sessionId":script.target.lock().await.clone(),"message":"later","delivery":"queue","onComplete":"none"}));
                }
            }
            if user.contains(r#""kind":"baka_worker""#) {
                script.outputs.lock().await.push(user.to_owned());
            }
            tool_call(format!("sleep-{n}"),SLEEP,json!({}))
        }).await;
        let fx = Boundary::open(mock, true).await;
        fx.owner.stop_baka_wake().await;
        let baka = open_baka_on(&fx).await;
        tokio::time::timeout(std::time::Duration::from_secs(25), async {
            for _ in 0..2 {
                let sent = send_baka(&fx, &baka, "create worker").await;
                fx.wait_done(&baka, &sent).await;
            }
            let mut workers: Vec<_> = fx
                .owner
                .baka_work_items()
                .await
                .unwrap()
                .items
                .into_iter()
                .map(|i| i.members[0].session_id.clone())
                .collect();
            workers.sort();
            let held = &workers[0];
            let other = &workers[1];
            *script.target.lock().await = Some(held.clone());
            fx.send(held, json!("hold this worker")).await;
            running.await.unwrap();
            let queued = send_baka(&fx, &baka, "queue more").await;
            fx.wait_done(&baka, &queued).await;
            let observed = fx.query("observe", json!({"sessionId":held})).await;
            let stopped = fx
                .mutate(
                    "stop",
                    json!({"sessionId":held, "runId":observed["latestRunId"]}),
                )
                .await;
            assert_eq!(stopped["requested"], true);
            let _ = release.send(());

            while fx.query("observe", json!({"sessionId":held})).await["run"] != Value::Null {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let queue = fx.query("queue", json!({"sessionId":held})).await;
            assert_eq!(queue["entries"][0]["kind"], "held", "{queue}");
            script.outputs.lock().await.clear();
            fx.owner.run_baka_wake_pass().await.unwrap();
            script.wait_for(held).await;
            fx.wait_idle(&baka).await;
            let sent = fx.send(other, json!("finish other worker")).await;
            fx.wait_done(other, &sent).await;
            fx.wait_idle(other).await;
            fx.owner.run_baka_wake_pass().await.unwrap();
            script.wait_for(other).await;
            fx.wait_idle(&baka).await;
            fx.owner.run_baka_wake_pass().await.unwrap();
            let tasks = fx.owner.baka_work_items().await.unwrap();
            let item = |id: &str| {
                tasks
                    .items
                    .iter()
                    .find(|i| i.members[0].session_id == id)
                    .unwrap()
            };
            assert!(!item(held).members[0].archived);
            assert_eq!(item(held).bucket, WorkBucket::Done);
            assert!(!item(other).members[0].archived);
            assert_eq!(item(other).bucket, WorkBucket::Done);
            assert_eq!(
                fx.query("observe", json!({"sessionId":other})).await["session"]["hasUnread"],
                false
            );
        })
        .await
        .unwrap();
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn work_items_group_workers_and_settle_native_members_without_archiving() {
        use super::settings_test_support::{Boundary, Script, mock_ai, reply, tool_call};
        use serde_json::json;
        use std::collections::BTreeSet;
        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |script,req,n| async move {
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                return reply("done");
            }
            if let Some(input) = script.target.lock().await.take() {
                return tool_call(format!("group-{n}"),GROUP_WORK,serde_json::from_str(&input).unwrap());
            }
            match n {
                0 | 1 => tool_call(format!("spawn-{n}"), "SessionCreate", json!({"title":format!("native-{n}")})),
                2 => tool_call("propose".into(), GROUP_WORK, json!({"title":"release"})),
                3 => tool_call("decide".into(), SEND_USER, json!({
                    "messageId":"release-question",
                    "messages":[{"text":"Release now?", "choices":{
                        "id":"publish", "prompt":"Ready?", "options":[{"id":"yes","label":"Yes"}]
                    }}]
                })),
                _ => tool_call(format!("sleep-{n}"), SLEEP, json!({})),
            }
        }).await;
        let fx = Boundary::open(mock, true).await;
        let baka = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka, "prepare release").await;
        fx.wait_done(&baka, &sent).await;
        let read = "bakaWorkItems";
        let change = "changeBakaWorkItem";
        let snapshot = fx.query(read, json!({})).await;
        let items = snapshot["items"].as_array().unwrap();
        assert_eq!(items.len(), 3, "{snapshot}");
        let workers: Vec<_> = items
            .iter()
            .filter(|i| i["members"].as_array().unwrap().len() == 1)
            .map(|i| {
                let member = &i["members"][0];
                let root = fx.root.root_id();
                let session = member["sessionId"].as_str().unwrap();
                assert_eq!(member["rootId"], root);
                assert_eq!(i["id"], format!("maka://root/{root}/session/{session}"));
                assert_eq!(member["adopted"], false);
                assert_eq!(i["bucket"], "done");
                member["sessionId"].clone()
            })
            .collect();
        assert_eq!(workers.len(), 2);
        let proposal = items.iter().find(|i| i["title"] == "release").unwrap();
        assert_eq!(proposal["bucket"], "needs_you");
        assert_eq!(proposal["statusOverride"], "proposed");
        let id = &proposal["id"];
        let user = fx.create_session_with_tools("ordinary", &[]).await;
        fx.mutate(change, json!({"kind":"adopt","sessionId":user}))
            .await;
        let adopted = fx.owner.baka_work_items().await.unwrap();
        assert!(adopted.items.iter().any(|item| {
            item.bucket == WorkBucket::Done
                && item
                    .members
                    .iter()
                    .any(|m| m.session_id == user && m.adopted)
        }));
        let mut members = workers.clone();
        members.push(json!(user));
        *script.target.lock().await = Some(
            json!({"id":id,"title":"release","memberSessionIds":members,"blocked":true})
                .to_string(),
        );
        let sent = send_baka(&fx, &baka, "group").await;
        fx.wait_done(&baka, &sent).await;
        let history = fx
            .query(
                "history",
                json!({"sessionId":baka,"position":{"kind":"tail"}}),
            )
            .await;
        let call = history["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .map(|row| &row["tool"]["call"])
            .find(|call| call["name"] == "GroupWork")
            .unwrap();
        assert_eq!(call["presentation"], "maka.agent.Builtin@1/GroupWork");
        let language = Language::system();
        assert_eq!(
            call["title"]["fallback"],
            maka_agent_facts::i18n::tool_title::with_target(
                language,
                maka_agent_facts::i18n::tool_title::update_task(language),
                "release (3)"
            )
        );
        let grouped = fx.query(read, json!({})).await;
        assert_eq!(grouped["items"].as_array().unwrap().len(), 1);
        assert_eq!(grouped["items"][0]["members"].as_array().unwrap().len(), 3);
        assert_eq!(grouped["items"][0]["bucket"], "needs_you");
        fx.mutate(
            change,
            json!({"kind":"mute_needs_you","id":id,"muted":true}),
        )
        .await;
        assert_eq!(
            fx.query(read, json!({})).await["items"][0]["bucket"],
            "done"
        );
        fx.mutate(
            change,
            json!({"kind":"mute_needs_you","id":id,"muted":false}),
        )
        .await;
        *script.target.lock().await = Some(
            json!({"id":id,"title":"release","memberSessionIds":members,"choiceIds":["publish"]})
                .to_string(),
        );
        let sent = send_baka(&fx, &baka, "link choices").await;
        fx.wait_done(&baka, &sent).await;
        let open = fx.query(read, json!({})).await;
        assert_eq!(open["items"][0]["bucket"], "needs_you");
        let choice = &open["items"][0]["openChoices"][0];
        assert_eq!(choice["choices"]["id"], "publish");
        fx.mutate(
            "dismissBakaChoice",
            json!({"sessionId":baka,"sequence":choice["sequence"],"choiceId":"publish"}),
        )
        .await;
        assert_eq!(
            fx.query(read, json!({})).await["items"][0]["bucket"],
            "done"
        );
        for member in &members {
            let session = member.as_str().unwrap();
            let sent = fx.send(session, json!("finish")).await;
            fx.wait_done(session, &sent).await;
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let snapshot = fx.query(read, json!({})).await;
                if snapshot["items"][0]["bucket"] == "done" {
                    break;
                }
                assert_eq!(snapshot["items"][0]["bucket"], "in_progress");
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("Baka consumed the group results");
        let snapshot = fx.query(read, json!({})).await;
        let item = &snapshot["items"][0];
        assert_eq!(item["mode"], "delegated");
        assert_eq!(item["bucket"], "done");
        let members = item["members"].as_array().unwrap();
        for worker in &workers {
            assert_eq!(
                members.iter().find(|m| m["sessionId"] == *worker).unwrap()["archived"],
                false
            );
            let observed = fx.query("observe", json!({"sessionId":worker})).await;
            assert_eq!(observed["session"]["archived"], false);
            assert_eq!(observed["session"]["hasUnread"], false);
        }
        assert_eq!(
            members.iter().find(|m| m["sessionId"] == user).unwrap()["archived"],
            false
        );
        assert_eq!(
            fx.query("observe", json!({"sessionId":user})).await["session"]["hasUnread"],
            true
        );
        fx.mutate(change, json!({"kind":"detach","sessionId":user}))
            .await;
        let remaining = fx.query(read, json!({})).await;
        let members = remaining["items"][0]["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(
            members
                .iter()
                .map(|m| m["sessionId"].as_str().unwrap())
                .collect::<BTreeSet<_>>(),
            workers
                .iter()
                .map(|w| w.as_str().unwrap())
                .collect::<BTreeSet<_>>()
        );
        assert_eq!(remaining["items"][0]["bucket"], "done");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn settled_worker_keeps_scheduled_task_running_and_accepts_followup_send() {
        use super::settings_test_support::{
            Boundary, Script, last_baka_user, last_tool, last_user, mock_ai, reply, tool_call,
            tools_after_last_user,
        };
        use serde_json::json;
        use std::time::Duration;

        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            if !req.tools.iter().any(|tool| tool.name == SLEEP) {
                let user = last_user(&req);
                if user.contains("arm monitor") && tools_after_last_user(&req) == 0 {
                    return tool_call(
                        format!("schedule-{n}"),
                        "ScheduledTask",
                        json!({
                            "request": {
                                "mode": "create",
                                "title": "PR poll",
                                "effect": "session",
                                "delivery": "followup",
                                "intentBody": "SCHEDULED-CHECK-FIRED",
                                "maxFires": 1,
                                "schedule": {
                                    "kind": "script",
                                    "everySeconds": 1,
                                    "source": "const n = (load('state')?.n ?? 0) + 1; return { trigger: n >= 2, dedupeKey: 'tick-' + n, state: { n } };"
                                }
                            }
                        }),
                    );
                }
                if user.contains("arm monitor") {
                    let output = last_tool(&req).expect("ScheduledTask tool output");
                    let parsed: Value = serde_json::from_str(output)
                        .unwrap_or_else(|e| panic!("ScheduledTask output not JSON: {e}: {output}"));
                    let id = parsed["taskId"]
                        .as_str()
                        .unwrap_or_else(|| panic!("ScheduledTask create failed: {output}"));
                    *script.target.lock().await = Some(id.to_owned());
                    return reply("monitor armed");
                }
                if user.contains("SCHEDULED-CHECK-FIRED") {
                    return reply("scheduled poll completed");
                }
                if user.contains("followup check") {
                    return reply("followup completed");
                }
                return reply("ok");
            }

            let user = last_baka_user(&req);
            if last_tool(&req).is_none() {
                if user.contains("start monitor") {
                    return tool_call(
                        format!("spawn-{n}"),
                        "SessionCreate",
                        json!({ "title": "PR Monitor" }),
                    );
                }
                if let Some(worker) = user.strip_prefix("dispatch-followup:") {
                    return tool_call(
                        format!("send-{n}"),
                        "SessionSend",
                        json!({
                            "sessionId": worker.trim(),
                            "message": "followup check",
                            "delivery": "queue"
                        }),
                    );
                }
            } else if user.contains("dispatch-followup:") {
                let out = last_tool(&req).unwrap_or("");
                assert!(
                    !out.contains("agent_session_configuration_changed")
                        && !out.contains(r#""kind":"rejected""#),
                    "SessionSend to settled worker must succeed, got: {out}"
                );
            }
            tool_call(format!("sleep-{n}"), SLEEP, json!({}))
        })
        .await;

        let fx =
            Boundary::open_full(mock, true, "danger_full_access", None, None, true, false).await;
        let baka = open_baka_on(&fx).await;
        let spawned = send_baka(&fx, &baka, "start monitor").await;
        fx.wait_done(&baka, &spawned).await;

        let board = fx.query("bakaWorkItems", json!({})).await;
        let worker = board["items"][0]["members"][0]["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();

        let armed = fx.send(&worker, json!("arm monitor")).await;
        fx.wait_done(&worker, &armed).await;
        fx.wait_idle(&worker).await;

        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let board = fx.query("bakaWorkItems", json!({})).await;
                if board["items"][0]["bucket"] == "done" {
                    assert_eq!(board["items"][0]["members"][0]["archived"], false);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("initial worker report settled to done");

        let observed = fx.query("observe", json!({"sessionId": worker})).await;
        assert_eq!(observed["session"]["archived"], false);
        assert_eq!(observed["session"]["hasUnread"], false);

        let task_id = script
            .target
            .lock()
            .await
            .clone()
            .expect("worker created scheduled task");
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let got = fx
                    .query("schedules", json!({"kind": "get", "taskId": task_id}))
                    .await;
                let task = &got["detail"]["task"];
                if task["status"] == "completed" {
                    assert_eq!(task["fireCount"], 1, "{got}");
                    assert!(task["lastError"].is_null(), "{got}");
                    assert_eq!(task["runs"][0]["outcome"], "ok", "{got}");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("scheduled task kept running after worker settled");

        fx.wait_idle(&worker).await;
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let board = fx.query("bakaWorkItems", json!({})).await;
                if board["items"][0]["bucket"] == "done" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("scheduled worker run settled to done");

        let followup = send_baka(&fx, &baka, &format!("dispatch-followup:{worker}")).await;
        fx.wait_done(&baka, &followup).await;
        fx.wait_idle(&worker).await;

        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let board = fx.query("bakaWorkItems", json!({})).await;
                if board["items"][0]["bucket"] == "done"
                    && fx.query("observe", json!({"sessionId": worker})).await["session"]["hasUnread"]
                        == false
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("follow-up run settled cleanly");

        let final_obs = fx.query("observe", json!({"sessionId": worker})).await;
        assert_eq!(final_obs["session"]["archived"], false);
        assert_eq!(final_obs["session"]["hasUnread"], false);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_skips_when_decision_model_unconfigured() {
        use super::settings_test_support::{Boundary, Script, mock_ai, tool_call};
        let decisions = FakeDecisionsService::new(false, FakeDecisionReply::Probability(0.99));
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, |_script, _req, n| async move {
            tool_call(
                format!("call-sleep-{n}"),
                SLEEP,
                serde_json::json!({
                    "reply": {
                        "messageId": "m-unconfigured",
                        "messages": [{ "text": "好的，我马上派人去查日志，稍后汇报。" }]
                    }
                }),
            )
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我查一下日志").await;
        fx.wait_done(&baka_id, &sent).await;

        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0
        );
        assert_eq!(
            fx.owner
                .baka
                .commitment_history_scans
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "unconfigured decision model must short-circuit before scanning durable history"
        );
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].text.contains("马上派人去查日志"));
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_allows_simple_qa_when_decision_model_says_no() {
        use super::settings_test_support::{Boundary, Script, mock_ai, tool_call};
        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.08));
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, |_script, _req, n| async move {
            tool_call(
                format!("call-sleep-{n}"),
                SLEEP,
                serde_json::json!({
                    "reply": {
                        "messageId": "m-qa",
                        "messages": [{ "text": "今天北京晴，22 度。" }]
                    }
                }),
            )
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        // Verify generic quick judgment works even when computer_risk/recommend_* are all disabled.
        let mut policy_snap = fx.config.runtime_policy().await.unwrap();
        policy_snap.policy.decisions.recommend_tools = false;
        policy_snap.policy.decisions.recommend_skills = false;
        policy_snap.policy.decisions.computer_risk = false;
        policy_snap.policy.decisions.dynamic_effort = false;
        fx.config
            .replace_runtime_policy(policy_snap.revision, policy_snap.policy)
            .await
            .unwrap();

        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "北京今天天气怎么样").await;
        fx.wait_done(&baka_id, &sent).await;

        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "今天北京晴，22 度。");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_nudges_once_on_empty_promise_then_allows_second_sleep() {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};
        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.95));
        let nudged = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let nudged_for_plan = nudged.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let nudged_for_plan = nudged_for_plan.clone();
            async move {
                if let Some(output) = last_tool(&req)
                    && output.contains("Commitment check: Your reply was not sent.")
                {
                    nudged_for_plan.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                // Intentionally retry sleep(reply) without dispatching to verify max_nudge = 1.
                tool_call(
                    format!("call-sleep-{n}"),
                    SLEEP,
                    serde_json::json!({
                        "reply": {
                            "messageId": "m-empty-promise",
                            "messages": [{ "text": "好的，我这就去派人查一下 PR 状态。" }]
                        }
                    }),
                )
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我盯一下那个 PR").await;
        fx.wait_done(&baka_id, &sent).await;

        assert!(
            nudged.load(std::sync::atomic::Ordering::SeqCst),
            "first empty-promise sleep must be rejected with Commitment check nudge"
        );
        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "second sleep must bypass decision model under max_nudge = 1"
        );
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].text.contains("派人查一下 PR 状态"));
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_nudges_after_send_user_and_allows_after_dispatch() {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};
        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.93));
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| async move {
            match last_tool(&req) {
                None => tool_call(
                    format!("call-send-{n}"),
                    SEND_USER,
                    serde_json::json!({
                        "messageId": "m-su-1",
                        "messages": [{ "text": "收到，我马上开个 worker 查构建报错。" }]
                    }),
                ),
                Some(output) if output.contains("Sent 1 message") => {
                    tool_call(format!("call-sleep-1-{n}"), SLEEP, serde_json::json!({}))
                }
                Some(output) if output.contains("Commitment check:") => tool_call(
                    format!("call-spawn-{n}"),
                    "SessionCreate",
                    serde_json::json!({ "title": "check-build" }),
                ),
                Some(_) => tool_call(format!("call-sleep-2-{n}"), SLEEP, serde_json::json!({})),
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "查一下构建报错").await;
        fx.wait_done(&baka_id, &sent).await;

        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].text.contains("马上开个 worker"));
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn send_user_persists_direct_handoffs_and_replays_after_detach() {
        use super::settings_test_support::{Boundary, Script, mock_ai, tool_call};
        use serde_json::json;

        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |script, _, n| async move {
            match script.target.lock().await.take() {
                Some(input) => {
                    let payload: Value = serde_json::from_str(&input).unwrap();
                    let tool = if payload.get("reply").is_some() {
                        SLEEP
                    } else {
                        SEND_USER
                    };
                    tool_call(format!("send-{n}"), tool, payload)
                }
                None => tool_call(format!("sleep-{n}"), SLEEP, json!({})),
            }
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let baka = open_baka_on(&fx).await;
        let target = fx.create_session_with_tools("Release", &[]).await;
        let change = "changeBakaWorkItem";
        fx.mutate(change, json!({"kind":"adopt","sessionId":target}))
            .await;
        let card = json!({"sessionId":target,"title":"Release","summary":"Review the build"});
        let mut call = json!({"messageId":"transfer","messages":[
            {"text":"Checks passed","handoff":{"sessionId":target}},
            {"handoff":card}
        ]});
        let send = async |payload: &Value| {
            *script.target.lock().await = Some(payload.to_string());
            let sent = send_baka(&fx, &baka, "transfer").await;
            fx.wait_done(&baka, &sent).await;
        };
        send(&call).await;
        assert_eq!(script.count("direct mode").await, 1);
        assert_eq!(fx.query("bakaOutbox", json!({})).await["through"], 0);

        fx.mutate(
            change,
            json!({"kind":"set_mode","id":target,"mode":"direct"}),
        )
        .await;
        send(&call).await;
        let page = fx.query("bakaOutbox", json!({})).await;
        assert_eq!(page["through"], 2);
        assert_eq!(page["preview"], "Release");
        let messages = &page["messages"];
        assert_eq!(messages[0]["text"], "Checks passed");
        assert_eq!(messages[0]["handoff"], json!({"sessionId":target}));
        assert_eq!(messages[1]["text"], "");
        assert_eq!(messages[1]["handoff"], card);
        let labels = fx
            .owner
            .baka_turn_landmark_labels(&baka, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(labels[messages[1]["turnId"].as_str().unwrap()], "Release");

        let root = "a".repeat(64);
        let uri = format!("maka://root/{root}/session/{target}");
        let binding = Uuid::new_v4();
        fx.owner
            .begin_remote_creation(&baka, &root, binding, WorkMode::Delegated)
            .await
            .unwrap();
        fx.owner
            .register_remote_creation(
                &baka,
                binding,
                maka_agent_api::contract::cross_root::WorkSnapshot {
                    member: WorkMember {
                        root_id: root.clone(),
                        session_id: target.clone(),
                        title: "Remote release".into(),
                        adopted: false,
                        archived: false,
                        working: false,
                        waiting: false,
                        failed: false,
                        preview: None,
                        updated_at: now(),
                    },
                    output_sequence: 0,
                    run: None,
                    terminal: None,
                    summary: None,
                    interaction: None,
                },
            )
            .await
            .unwrap();
        let mut remote = json!({"messageId":"remote","messages":[
            {"text":"Checks passed"},
            {"handoff":{"sessionId":uri,"title":"Remote release"}}
        ]});
        send(&remote).await;
        assert_eq!(script.count("direct mode").await, 2);
        assert_eq!(fx.query("bakaOutbox", json!({})).await["through"], 2);

        fx.mutate(change, json!({"kind":"detach","sessionId":target}))
            .await;
        call["messages"][0]["handoff"]["rootId"] = json!(fx.owner.data_source.state_domain);
        send(&call).await;
        assert_eq!(script.count("Already sent").await, 1);
        call["messages"][1]["handoff"]["summary"] = json!("Different build");
        send(&call).await;
        assert_eq!(script.count("different content").await, 1);
        let tail = fx.query("bakaOutbox", json!({"tail":true})).await;
        assert_eq!(&tail["messages"], messages);

        fx.mutate(change, json!({"kind":"set_mode","id":uri,"mode":"direct"}))
            .await;
        let mut conflict = remote.clone();
        conflict["messages"][1]["handoff"]["rootId"] = json!(fx.owner.data_source.state_domain);
        send(&conflict).await;
        assert_eq!(fx.query("bakaOutbox", json!({})).await["through"], 2);
        send(&json!({"reply":remote})).await;
        let expected = json!({"rootId":root,"sessionId":target,"title":"Remote release"});
        let page = fx.query("bakaOutbox", json!({"after":2})).await;
        assert_eq!(page["through"], 4);
        assert_eq!(page["messages"][1]["handoff"], expected);
        assert_eq!(page["preview"], "Remote release");

        let key = wake::watch_key(&uri);
        let (revision, watch) = fx.owner.baka.read::<wake::Watch>(&key).await.unwrap();
        let mut watch = watch.unwrap();
        watch.remote.as_mut().unwrap().snapshot.member.archived = true;
        fx.owner
            .baka
            .storage
            .batch(vec![Baka::mutation(key, revision, &watch).unwrap()])
            .await
            .unwrap();
        send(&json!({"messageId":"archived","messages":[{"handoff":expected}]})).await;
        assert_eq!(script.count("direct mode").await, 3);
        remote["messages"][1]["handoff"] = expected.clone();
        send(&remote).await;
        assert_eq!(script.count("Already sent").await, 2);
        remote["messages"][1]["handoff"]["rootId"] = json!("b".repeat(64));
        send(&remote).await;
        assert_eq!(script.count("different content").await, 2);
        let history = fx
            .query("bakaOutbox", json!({"sessionId":baka,"tail":true}))
            .await;
        assert_eq!(history["through"], 4);
        assert_eq!(history["messages"][3]["handoff"], expected);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn send_user_quotes_deduplicate_sources_and_strip_caller_snapshots() {
        use super::settings_test_support::{
            Boundary, Script, last_tool, last_user, mock_ai, tool_call,
        };
        const ORIGINAL: &str =
            "Release palette: amber.\nVerification: keep the existing checklist.";
        let seen_quote_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let prompt_capture = seen_quote_prompts.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let prompt_capture = prompt_capture.clone();
            async move {
                if last_tool(&req).is_none() {
                    let prompt = last_user(&req).to_owned();
                    if prompt.contains("Start the synthetic exchange") {
                        tool_call(
                            format!("call-send-{n}"),
                            SEND_USER,
                            serde_json::json!({
                                "messageId": "synthetic-publication",
                                "messages": [{"text": ORIGINAL}]
                            }),
                        )
                    } else {
                        prompt_capture.lock().unwrap().push(prompt);
                        tool_call(format!("call-sleep-{n}"), SLEEP, serde_json::json!({}))
                    }
                } else {
                    tool_call(format!("call-sleep-{n}"), SLEEP, serde_json::json!({}))
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let baka_id = open_baka_on(&fx).await;
        let first = send_baka(&fx, &baka_id, "Start the synthetic exchange").await;
        fx.wait_done(&baka_id, &first).await;
        let outbox = fx
            .query(
                "bakaOutbox",
                serde_json::json!({"sessionId": baka_id, "tail": true}),
            )
            .await;
        assert_eq!(outbox["messages"][0]["text"], ORIGINAL);
        let source_turn_id = outbox["messages"][0]["turnId"].clone();

        let provenance = serde_json::json!({
            "sessionId": baka_id,
            "sessionName": "Synthetic chat",
            "capturedAt": 1,
            "truncated": false
        });
        let legacy = serde_json::json!({
            "text": "legacy excerpt",
            "label": "Baka",
            "sourceMessageId": "baka/1",
            "source": provenance
        });
        let selected = serde_json::json!({
            "text": "amber",
            "label": "Baka",
            "sourceMessageId": "baka/1",
            "sourceTurnId": source_turn_id,
            "source": provenance
        });
        let mut annotated = selected.clone();
        annotated["text"] = serde_json::json!("Verification");
        annotated["note"] = serde_json::json!("Explain the colour");
        annotated["sourceSnapshot"] = serde_json::json!("caller-supplied snapshot");
        let unrelated = serde_json::json!({
            "text": "ordinary excerpt",
            "sourceMessageId": "assistant/1",
            "sourceSnapshot": "untrusted ordinary snapshot"
        });
        let sent = fx
            .send(
                &baka_id,
                serde_json::json!({
                    "message": "Follow up on the marked phrases",
                    "backend": fx.backend(),
                    "quotes": [legacy, selected, annotated, unrelated]
                }),
            )
            .await;
        fx.wait_done(&baka_id, &sent).await;

        let entry = fx
            .owner
            .durable
            .queue()
            .message_entry(
                baka_id.clone(),
                sent["messageId"].as_str().unwrap().to_owned(),
            )
            .await
            .unwrap()
            .expect("delivered quoted message");
        let bytes = fx
            .owner
            .durable
            .queue()
            .content(baka_id.clone(), entry.request.id, entry.request.source)
            .await
            .unwrap();
        let source: maka_agent_facts::message::RootSourceMessage =
            serde_json::from_slice(&bytes).unwrap();
        let persisted = serde_json::to_value(source).unwrap();
        let quotes = persisted["content"]["quotes"].as_array().unwrap();
        assert_eq!(quotes.len(), 4);
        assert_eq!(
            quotes
                .iter()
                .filter(|quote| quote.get("sourceSnapshot").is_some())
                .count(),
            1
        );
        assert!(quotes[0].get("sourceSnapshot").is_none());
        assert_eq!(quotes[1]["sourceSnapshot"], ORIGINAL);
        assert!(quotes[2].get("sourceSnapshot").is_none());
        assert!(quotes[3].get("sourceSnapshot").is_none());
        let persisted_text = persisted.to_string();
        assert!(!persisted_text.contains("caller-supplied snapshot"));
        assert!(!persisted_text.contains("untrusted ordinary snapshot"));

        let prompts = seen_quote_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        let prompt = &prompts[0];
        assert!(prompt.contains("<quoted_excerpt"));
        assert!(prompt.contains("<annotated_excerpt"));
        assert!(prompt.contains("<user_comment>\nExplain the colour\n</user_comment>"));
        assert!(prompt.contains("<excerpt>\namber\n</excerpt>"));
        assert!(prompt.contains("<excerpt>\nVerification\n</excerpt>"));
        assert!(prompt.contains("legacy excerpt"));
        assert!(prompt.contains("ordinary excerpt"));
        assert!(!prompt.contains("caller-supplied snapshot"));
        assert!(!prompt.contains("untrusted ordinary snapshot"));
        assert_eq!(prompt.matches("<source_message").count(), 1);
        assert_eq!(prompt.matches(ORIGINAL).count(), 1);
        assert!(
            prompt.contains(&format!(
                "<source_message message_id=\"baka/1\" turn_id=\"{}\">\n{ORIGINAL}\n</source_message>",
                source_turn_id.as_str().unwrap()
            )),
            "quoted prompt must contain the complete original publication once: {prompt:?}"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn send_user_reply_to_message_id_projects_cleanly_accepts_delivered_and_rejects_undelivered()
     {
        use super::settings_test_support::{
            Boundary, Script, last_tool, last_user, mock_ai, tool_call,
        };
        let seen_user_prompt = Arc::new(std::sync::Mutex::new(String::new()));
        let seen_invalid_err = Arc::new(std::sync::Mutex::new(String::new()));
        let extracted_id_slot = Arc::new(std::sync::Mutex::new(String::new()));
        let prompt_capture = seen_user_prompt.clone();
        let err_capture = seen_invalid_err.clone();
        let id_capture = extracted_id_slot.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let prompt_capture = prompt_capture.clone();
            let err_capture = err_capture.clone();
            let id_capture = id_capture.clone();
            async move {
                match last_tool(&req) {
                    None => {
                        let prompt = last_user(&req).to_owned();
                        if let Some(rest) = prompt.strip_prefix("[userMessageId: ")
                            && let Some((id, _)) = rest.split_once("]\n")
                        {
                            *id_capture.lock().unwrap() = id.to_owned();
                        }
                        *prompt_capture.lock().unwrap() = prompt;
                        // First try an undelivered/nonexistent replyToMessageId.
                        tool_call(
                            format!("call-send-invalid-{n}"),
                            SEND_USER,
                            serde_json::json!({
                                "messageId": "m-reply-invalid",
                                "messages": [{
                                    "text": "Should be rejected.",
                                    "replyToMessageId": "m-undelivered-target"
                                }]
                            }),
                        )
                    }
                    Some(output) if output.contains("must refer to a delivered user message") => {
                        *err_capture.lock().unwrap() = output.to_owned();
                        let delivered_id = id_capture.lock().unwrap().clone();
                        tool_call(
                            format!("call-send-valid-{n}"),
                            SEND_USER,
                            serde_json::json!({
                                "messageId": "m-reply-valid",
                                "messages": [{
                                    "text": "Replying directly to your delivered message.",
                                    "replyToMessageId": delivered_id
                                }]
                            }),
                        )
                    }
                    Some(_) => tool_call(format!("call-sleep-{n}"), SLEEP, serde_json::json!({})),
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, None).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "check my exact message").await;
        let sent_id = sent["messageId"]
            .as_str()
            .expect("sent messageId")
            .to_owned();
        fx.wait_done(&baka_id, &sent).await;

        // Model prompt receives [userMessageId: ...] at projection time...
        let projected = seen_user_prompt.lock().unwrap().clone();
        assert!(
            projected.contains(&format!(
                "[userMessageId: {sent_id}]\ncheck my exact message"
            )),
            "expected projected userMessageId header, got: {projected:?}"
        );
        // ...while persisted queue content stays clean (unpolluted by [userMessageId: ...]).
        let entry = fx
            .owner
            .durable
            .queue()
            .message_entry(baka_id.clone(), sent_id.clone())
            .await
            .unwrap()
            .expect("delivered queue entry");
        let bytes = fx
            .owner
            .durable
            .queue()
            .content(baka_id.clone(), entry.request.id, entry.request.source)
            .await
            .unwrap();
        let source: maka_agent_facts::message::RootSourceMessage =
            serde_json::from_slice(&bytes).unwrap();
        assert_eq!(source.message.content.text, "check my exact message");

        // Undelivered target was rejected; delivered target succeeded and persisted.
        assert!(
            seen_invalid_err
                .lock()
                .unwrap()
                .contains("must refer to a delivered user message")
        );
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            msgs[0].reply_to_message_id.as_deref(),
            Some(sent_id.as_str())
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_skips_decision_model_when_dispatched_or_choice_card() {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};
        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.99));
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| async move {
            let user = super::settings_test_support::last_baka_user(&req);
            if user.contains("send-user-choice-case") {
                return match last_tool(&req) {
                    None => tool_call(
                        format!("call-send-choice-{n}"),
                        SEND_USER,
                        serde_json::json!({
                            "messageId": "m-su-choice",
                            "messages": [{
                                "text": "需要你确认一下：",
                                "choices": {
                                    "id": "confirm-step",
                                    "prompt": "是否继续？",
                                    "options": [
                                        { "id": "yes", "label": "继续" }
                                    ]
                                }
                            }]
                        }),
                    ),
                    Some(_) => tool_call(
                        format!("call-sleep-su-choice-{n}"),
                        SLEEP,
                        serde_json::json!({}),
                    ),
                };
            }
            if user.contains("choice-card-case") {
                return tool_call(
                    format!("call-sleep-choice-{n}"),
                    SLEEP,
                    serde_json::json!({
                        "reply": {
                            "messageId": "m-choice",
                            "messages": [{
                                "text": "你想怎么处理这个分支？",
                                "choices": {
                                    "id": "branch-action",
                                    "prompt": "选择一个操作",
                                    "options": [
                                        { "id": "merge", "label": "合并" },
                                        { "id": "close", "label": "关闭" }
                                    ]
                                }
                            }]
                        }
                    }),
                );
            }
            match last_tool(&req) {
                None => tool_call(
                    format!("call-spawn-{n}"),
                    "SessionCreate",
                    serde_json::json!({ "title": "already-dispatched" }),
                ),
                Some(_) => tool_call(
                    format!("call-sleep-dispatched-{n}"),
                    SLEEP,
                    serde_json::json!({
                        "reply": {
                            "messageId": "m-dispatched",
                            "messages": [{ "text": "已经派人去查了，稍后汇报。" }]
                        }
                    }),
                ),
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        let mut policy_snap = fx.config.runtime_policy().await.unwrap();
        policy_snap.policy.decisions.recommend_tools = false;
        policy_snap.policy.decisions.recommend_skills = false;
        policy_snap.policy.decisions.computer_risk = false;
        policy_snap.policy.decisions.dynamic_effort = false;
        fx.config
            .replace_runtime_policy(policy_snap.revision, policy_snap.policy)
            .await
            .unwrap();
        let baka_id = open_baka_on(&fx).await;

        let sent2 = send_baka(&fx, &baka_id, "choice-card-case").await;
        fx.wait_done(&baka_id, &sent2).await;
        assert_eq!(
            decisions
                .status_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "sleep(reply) with inline choices must short-circuit before status probe"
        );

        let sent1 = send_baka(&fx, &baka_id, "dispatched-case").await;
        fx.wait_done(&baka_id, &sent1).await;

        let sent3 = send_baka(&fx, &baka_id, "send-user-choice-case").await;
        fx.wait_done(&baka_id, &sent3).await;

        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "dispatched turns and choice-card turns must never evaluate decision model"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_fails_open_on_decision_error_and_timeout() {
        use super::settings_test_support::{Boundary, Script, mock_ai, tool_call};
        let failing = FakeDecisionsService::new(true, FakeDecisionReply::Failed("upstream 503"));
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, |_script, _req, n| async move {
            tool_call(
                format!("call-sleep-{n}"),
                SLEEP,
                serde_json::json!({
                    "reply": {
                        "messageId": "m-fail-open",
                        "messages": [{ "text": "好的，我马上去查。" }]
                    }
                }),
            )
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(failing.clone())).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我查").await;
        fx.wait_done(&baka_id, &sent).await;
        assert_eq!(
            failing
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        fx.shutdown().await;

        let slow = FakeDecisionsService::new(
            true,
            FakeDecisionReply::DelayThenProbability(std::time::Duration::from_secs(10), 0.99),
        );
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, |_script, _req, n| async move {
            tool_call(
                format!("call-sleep-timeout-{n}"),
                SLEEP,
                serde_json::json!({
                    "reply": {
                        "messageId": "m-timeout-open",
                        "messages": [{ "text": "好的，我马上跟进。" }]
                    }
                }),
            )
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(slow.clone())).await;
        // Also verify judge_yes_no directly enforces a tight custom timeout budget.
        let scope = maka_capabilities::call::Issuer::default()
            .issue(
                maka_capabilities::call::Identity::Native,
                CancellationToken::new(),
            )
            .unwrap();
        let started = std::time::Instant::now();
        let (short_verdict, _) = fx
            .owner
            .judge_yes_no_scoped(
                decisions::YesNoPrompt {
                    input: serde_json::json!("check"),
                    instructions: "Is true?",
                    when_true: "yes",
                    when_false: "no",
                },
                std::time::Duration::from_millis(60),
                &scope,
                &CancellationToken::new(),
                true,
            )
            .await;
        assert_eq!(short_verdict, None);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));

        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我跟进").await;
        fx.wait_done(&baka_id, &sent).await;
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        fx.shutdown().await;

        // Provider ignoring cancellation must still fail open promptly without waiting on resource drain.
        let unresponsive = FakeDecisionsService::new(
            true,
            FakeDecisionReply::IgnoreCancelDelay(std::time::Duration::from_secs(2), 0.99),
        );
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, |_script, _req, _n| async move { None }).await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(unresponsive)).await;
        let baka_id = open_baka_on(&fx).await;
        let fake_context = ToolCallContext {
            execution: maka_agent_facts::durable::ExecutionIdentity {
                session_id: baka_id,
                turn_id: "turn-timeout".into(),
                run_id: maka_agent_facts::durable::RunId::new(),
            },
            operation_id: "op-timeout".into(),
            call: maka_agent_facts::tool_call::ToolCallIdentity {
                tool_call_id: "call-timeout".into(),
                origin: maka_agent_facts::tool_call::ToolOrigin::Standalone,
            },
            custody: None,
        };
        let started = std::time::Instant::now();
        let verdict = fx
            .owner
            .judge_yes_no_ready_for_tool(
                &fake_context,
                &maka_sandbox::Sandbox::Disabled,
                decisions::YesNoPrompt {
                    input: serde_json::json!("check"),
                    instructions: "Is true?",
                    when_true: "yes",
                    when_false: "no",
                },
                std::time::Duration::from_millis(60),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(verdict, None);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "timeout must return immediately instead of waiting on resource drain ({:?})",
            started.elapsed()
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_does_not_treat_readonly_scheduled_task_or_failed_dispatch_as_dispatched()
     {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};
        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.96));
        let nudges = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let nudges_for_plan = nudges.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let nudges_for_plan = nudges_for_plan.clone();
            async move {
                let user = super::settings_test_support::last_user(&req);
                if let Some(output) = last_tool(&req) {
                    if output.contains("Commitment check: Your reply was not sent.") {
                        nudges_for_plan.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        return tool_call(
                            format!("call-sleep-after-nudge-{n}"),
                            SLEEP,
                            serde_json::json!({
                                "reply": {
                                    "messageId": format!("m-final-{n}"),
                                    "messages": [{ "text": "已如实说明现状。" }]
                                }
                            }),
                        );
                    }
                    return tool_call(
                        format!("call-sleep-promise-{n}"),
                        SLEEP,
                        serde_json::json!({
                            "reply": {
                                "messageId": format!("m-promise-{n}"),
                                "messages": [{ "text": "好的，我马上去帮你建任务跟进。" }]
                            }
                        }),
                    );
                }
                if user.contains("readonly-scheduled-list") {
                    tool_call(
                        format!("call-sched-list-{n}"),
                        "ScheduledTask",
                        serde_json::json!({ "request": { "mode": "list" } }),
                    )
                } else {
                    tool_call(
                        format!("call-failed-send-{n}"),
                        "SessionSend",
                        serde_json::json!({
                            "sessionId": "nonexistent-worker-id",
                            "message": "ping"
                        }),
                    )
                }
            }
        })
        .await;
        let fx =
            Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, Some(decisions.clone()))
                .await;
        let baka_id = open_baka_on(&fx).await;

        let sent1 = send_baka(&fx, &baka_id, "readonly-scheduled-list").await;
        fx.wait_done(&baka_id, &sent1).await;

        let sent2 = send_baka(&fx, &baka_id, "failed-dispatch-call").await;
        fx.wait_done(&baka_id, &sent2).await;

        assert_eq!(
            nudges.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "both readonly ScheduledTask(list) and failed SessionSend must still trigger commitment check"
        );
        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            2
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_tail_truncation_preserves_final_commitment_after_long_prefix() {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};
        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.95));
        let nudged = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let nudged_for_plan = nudged.clone();
        let long_prefix = "前置背景分析说明。".repeat(300);
        let trailing_promise = "好的，我马上去派人查一下构建日志并汇报。";
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let nudged_for_plan = nudged_for_plan.clone();
            let long_prefix = long_prefix.clone();
            async move {
                match last_tool(&req) {
                    None => tool_call(
                        format!("call-send-long-{n}"),
                        SEND_USER,
                        serde_json::json!({
                            "messageId": "m-long-prefix",
                            "messages": [{ "text": long_prefix }]
                        }),
                    ),
                    Some(output) if output.contains("Commitment check:") => {
                        nudged_for_plan.store(true, std::sync::atomic::Ordering::SeqCst);
                        tool_call(format!("call-sleep-2-{n}"), SLEEP, serde_json::json!({}))
                    }
                    Some(_) => tool_call(
                        format!("call-sleep-tail-{n}"),
                        SLEEP,
                        serde_json::json!({
                            "reply": {
                                "messageId": "m-tail-promise",
                                "messages": [{ "text": trailing_promise }]
                            }
                        }),
                    ),
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我看看构建失败原因").await;
        fx.wait_done(&baka_id, &sent).await;

        assert!(nudged.load(std::sync::atomic::Ordering::SeqCst));
        let captured = decisions
            .last_evaluate_input
            .lock()
            .unwrap()
            .clone()
            .expect("captured evaluation input");
        let assistant_reply = captured["input"]["assistantReply"]
            .as_str()
            .expect("assistantReply string");
        assert!(
            assistant_reply.ends_with(trailing_promise),
            "tail truncation must preserve final sleep.reply commitment, got tail: {:?}",
            assistant_reply.chars().rev().take(60).collect::<String>()
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_requires_scheduled_task_for_periodic_request_even_after_dispatch_without_reply()
     {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};

        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.99));
        let nudged = Arc::new(std::sync::Mutex::new(None::<String>));
        let nudged_for_plan = nudged.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let nudged_for_plan = nudged_for_plan.clone();
            async move {
                let step = super::settings_test_support::tools_after_last_user(&req);
                match step {
                    0 => tool_call(
                        format!("call-periodic-worker-{n}"),
                        "SessionCreate",
                        serde_json::json!({ "title": "periodic-check-worker" }),
                    ),
                    1 => tool_call(
                        format!("call-periodic-sleep-1-{n}"),
                        SLEEP,
                        serde_json::json!({}),
                    ),
                    2 => {
                        if let Some(output) = last_tool(&req) {
                            *nudged_for_plan.lock().unwrap() = Some(output.to_owned());
                        }
                        tool_call(
                            format!("call-periodic-schedule-{n}"),
                            "ScheduledTask",
                            serde_json::json!({
                                "request": {
                                    "mode": "create",
                                    "title": "Check Maka commits every 30 minutes",
                                    "intentBody": "Check Maka commits and report changes",
                                    "schedule": {
                                        "kind": "interval",
                                        "everySeconds": 1800,
                                        "startAt": 4_102_444_800_000i64
                                    }
                                }
                            }),
                        )
                    }
                    _ => tool_call(
                        format!("call-periodic-sleep-2-{n}"),
                        SLEEP,
                        serde_json::json!({}),
                    ),
                }
            }
        })
        .await;
        let fx =
            Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, Some(decisions.clone()))
                .await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我每半小时检查下 maka 的代码提交").await;
        fx.wait_done(&baka_id, &sent).await;

        let nudged = nudged
            .lock()
            .unwrap()
            .clone()
            .expect("periodic sleep without ScheduledTask must be nudged");
        assert!(nudged.contains("Commitment check:"), "got: {nudged}");
        assert!(nudged.contains("ScheduledTask"), "got: {nudged}");
        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "periodic guard must evaluate the user request once before ScheduledTask is created"
        );
        let page = fx
            .query(
                "schedules",
                serde_json::json!({"kind": "list", "sessionId": baka_id}),
            )
            .await;
        assert!(
            page["tasks"]
                .as_array()
                .is_some_and(|tasks| tasks.iter().any(|task| {
                    task["title"] == "Check Maka commits every 30 minutes"
                        && task["status"] == "active"
                        && task["schedule"]["kind"] == "interval"
                        && task["schedule"]["everySeconds"] == 1800
                })),
            "periodic ScheduledTask must actually be created: {page}"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_periodic_nudge_marks_reply_unsent_after_send_user_progress() {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};

        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.99));
        let nudged = Arc::new(std::sync::Mutex::new(None::<String>));
        let nudged_for_plan = nudged.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let nudged_for_plan = nudged_for_plan.clone();
            async move {
                let step = super::settings_test_support::tools_after_last_user(&req);
                match step {
                    0 => tool_call(
                        format!("call-progress-{n}"),
                        SEND_USER,
                        serde_json::json!({
                            "messageId": "m-progress",
                            "messages": [{ "text": "我先确认一下定时检查的配置。" }]
                        }),
                    ),
                    1 => tool_call(
                        format!("call-progress-sleep-{n}"),
                        SLEEP,
                        serde_json::json!({
                            "reply": {
                                "messageId": "m-progress-final",
                                "messages": [{ "text": "好的，我会每半小时检查并汇报。" }]
                            }
                        }),
                    ),
                    _ => {
                        if let Some(output) = last_tool(&req) {
                            *nudged_for_plan.lock().unwrap() = Some(output.to_owned());
                        }
                        tool_call(
                            format!("call-progress-final-{n}"),
                            SLEEP,
                            serde_json::json!({}),
                        )
                    }
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我每半小时检查下 maka 的代码提交").await;
        fx.wait_done(&baka_id, &sent).await;

        let nudged = nudged
            .lock()
            .unwrap()
            .clone()
            .expect("periodic sleep(reply) after SendUser progress must be nudged");
        assert!(
            nudged.contains("Commitment check: Your reply was not sent."),
            "pending sleep(reply) must retain the unsent warning after earlier SendUser progress: {nudged}"
        );
        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        let messages = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(
            messages.len(),
            1,
            "only the earlier progress update was sent"
        );
        assert_eq!(messages[0].text, "我先确认一下定时检查的配置。");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_periodic_nudge_marks_reply_unsent_after_dispatch() {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};

        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.99));
        let nudged = Arc::new(std::sync::Mutex::new(None::<String>));
        let nudged_for_plan = nudged.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let nudged_for_plan = nudged_for_plan.clone();
            async move {
                let step = super::settings_test_support::tools_after_last_user(&req);
                match step {
                    0 => tool_call(
                        format!("call-unsent-worker-{n}"),
                        "SessionCreate",
                        serde_json::json!({ "title": "unsent-reply-worker" }),
                    ),
                    1 => tool_call(
                        format!("call-unsent-sleep-{n}"),
                        SLEEP,
                        serde_json::json!({
                            "reply": {
                                "messageId": "m-unsent",
                                "messages": [{ "text": "好的，我会每半小时检查并汇报。" }]
                            }
                        }),
                    ),
                    _ => {
                        if let Some(output) = last_tool(&req) {
                            *nudged_for_plan.lock().unwrap() = Some(output.to_owned());
                        }
                        tool_call(
                            format!("call-unsent-final-{n}"),
                            SLEEP,
                            serde_json::json!({}),
                        )
                    }
                }
            }
        })
        .await;
        let fx = Boundary::open_baka_with_decisions(mock, Some(decisions.clone())).await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我每半小时检查下 maka 的代码提交").await;
        fx.wait_done(&baka_id, &sent).await;

        let nudged = nudged
            .lock()
            .unwrap()
            .clone()
            .expect("periodic sleep with pending reply must be nudged");
        assert!(
            nudged.contains("Commitment check: Your reply was not sent."),
            "pending sleep(reply) must retain the unsent warning: {nudged}"
        );
        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(
            fx.owner
                .baka
                .recent_messages(&baka_id, 10)
                .await
                .unwrap()
                .is_empty(),
            "rejected sleep(reply) must not deliver the pending reply"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_allows_periodic_request_when_scheduled_task_created_first() {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};

        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.99));
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| async move {
            let step = super::settings_test_support::tools_after_last_user(&req);
            if step == 0 {
                return tool_call(
                    format!("call-periodic-first-{n}"),
                    "ScheduledTask",
                    serde_json::json!({
                        "request": {
                            "mode": "create",
                            "title": "Periodic commit check",
                            "intentBody": "Check Maka commits and report changes",
                            "schedule": {
                                "kind": "interval",
                                "everySeconds": 1800,
                                "startAt": 4_102_444_800_000i64
                            }
                        }
                    }),
                );
            }
            assert!(
                last_tool(&req).is_some_and(|output| {
                    serde_json::from_str::<Value>(output)
                        .ok()
                        .and_then(|value| value["taskId"].as_str().map(str::to_owned))
                        .is_some()
                }),
                "ScheduledTask create must succeed before sleep"
            );
            tool_call(
                format!("call-periodic-first-sleep-{n}"),
                SLEEP,
                serde_json::json!({
                    "reply": {
                        "messageId": "m-periodic-created",
                        "messages": [{ "text": "好的，已经建好每半小时检查的定时任务。" }]
                    }
                }),
            )
        })
        .await;
        let fx =
            Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, Some(decisions.clone()))
                .await;
        let baka_id = open_baka_on(&fx).await;
        let sent = send_baka(&fx, &baka_id, "帮我每半小时检查下 maka 的代码提交").await;
        fx.wait_done(&baka_id, &sent).await;

        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "successful ScheduledTask creation must bypass the periodic commitment judge"
        );
        let page = fx
            .query(
                "schedules",
                serde_json::json!({"kind": "list", "sessionId": baka_id}),
            )
            .await;
        assert!(
            page["tasks"]
                .as_array()
                .is_some_and(|tasks| tasks.iter().any(|task| {
                    task["title"] == "Periodic commit check"
                        && task["status"] == "active"
                        && task["schedule"]["kind"] == "interval"
                })),
            "periodic ScheduledTask must exist: {page}"
        );
        let msgs = fx.owner.baka.recent_messages(&baka_id, 10).await.unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].text, "好的，已经建好每半小时检查的定时任务。");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn commitment_guard_recognizes_real_scheduled_task_create_and_catches_business_rejected_dispatch()
     {
        use super::settings_test_support::{Boundary, Script, last_tool, mock_ai, tool_call};

        assert!(is_business_rejected_dispatch(
            "SessionSend",
            &serde_json::json!({ "kind": "rejected", "reason": "model_unavailable" })
        ));
        assert!(!is_business_rejected_dispatch(
            "SessionSend",
            &serde_json::json!({ "kind": "started", "sessionId": "s1" })
        ));
        assert!(is_business_rejected_dispatch(
            "RoomSpaceAct",
            &serde_json::json!({ "ok": false, "roomId": "r1" })
        ));
        assert!(!is_business_rejected_dispatch(
            "RoomSpaceAct",
            &serde_json::json!({ "ok": true, "roomId": "r1" })
        ));

        let decisions = FakeDecisionsService::new(true, FakeDecisionReply::Probability(0.98));
        let rejected_nudged = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let rejected_nudged_for_plan = rejected_nudged.clone();
        let observed_send_output = Arc::new(std::sync::Mutex::new(None::<String>));
        let observed_send_output_for_plan = observed_send_output.clone();
        let created_worker = Arc::new(std::sync::Mutex::new(None::<String>));
        let created_worker_for_plan = created_worker.clone();
        let script = Arc::new(Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let rejected_nudged_for_plan = rejected_nudged_for_plan.clone();
            let observed_send_output_for_plan = observed_send_output_for_plan.clone();
            let created_worker_for_plan = created_worker_for_plan.clone();
            async move {
                let user = super::settings_test_support::last_baka_user(&req);
                let step = super::settings_test_support::tools_after_last_user(&req);
                if user.contains("create-scheduled-task") {
                    return if step == 0 {
                        tool_call(
                            format!("call-sched-create-{n}"),
                            "ScheduledTask",
                            serde_json::json!({
                                "request": {
                                    "mode": "create",
                                    "title": "Follow up reminder",
                                    "intentBody": "Check build status",
                                    "schedule": {
                                        "kind": "once",
                                        "runAt": 4_102_444_800_000i64
                                    }
                                }
                            }),
                        )
                    } else {
                        tool_call(
                            format!("call-sleep-sched-ok-{n}"),
                            SLEEP,
                            serde_json::json!({
                                "reply": {
                                    "messageId": "m-sched-created",
                                    "messages": [{ "text": "好的，已经建好定时任务，到点自动检查并汇报。" }]
                                }
                            }),
                        )
                    };
                }
                if user.contains("spawn-bad-model-worker") {
                    return if step == 0 {
                        tool_call(
                            format!("call-spawn-bad-{n}"),
                            "SessionCreate",
                            serde_json::json!({
                                "title": "bad-model-worker"
                            }),
                        )
                    } else {
                        if let Some(output) = last_tool(&req)
                            && let Ok(val) = serde_json::from_str::<Value>(output)
                            && let Some(id) = val["session"]["id"].as_str()
                        {
                            *created_worker_for_plan.lock().unwrap() = Some(id.to_owned());
                        }
                        tool_call(format!("call-sleep-spawn-{n}"), SLEEP, serde_json::json!({}))
                    };
                }
                if user.contains("quick-worker-finish") {
                    return super::settings_test_support::reply("worker done");
                }
                if let Some((_, rest)) = user.split_once("business-rejected-send:") {
                    let mut parts = rest.lines().next().unwrap_or("").trim().split('|');
                    let worker_id = parts.next().unwrap_or("");
                    let finished_run_id = parts.next().unwrap_or("");
                    if step == 0 {
                        return tool_call(
                            format!("call-rejected-send-{n}"),
                            "SessionSend",
                            serde_json::json!({
                                "sessionId": worker_id,
                                "message": "check logs",
                                "expectedRunId": finished_run_id
                            }),
                        );
                    }
                    if let Some(output) = last_tool(&req)
                        && output.contains("Commitment check: Your reply was not sent.")
                    {
                        rejected_nudged_for_plan
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        return tool_call(
                            format!("call-sleep-rejected-final-{n}"),
                            SLEEP,
                            serde_json::json!({
                                "reply": {
                                    "messageId": "m-rejected-final",
                                    "messages": [{ "text": "模型不可用，派发被拒。" }]
                                }
                            }),
                        );
                    }
                    if let Some(output) = last_tool(&req) {
                        *observed_send_output_for_plan.lock().unwrap() = Some(output.to_owned());
                    }
                    return tool_call(
                        format!("call-sleep-rejected-promise-{n}"),
                        SLEEP,
                        serde_json::json!({
                            "reply": {
                                "messageId": "m-rejected-promise",
                                "messages": [{ "text": "好的，我已经派人去查日志了，马上汇报。" }]
                            }
                        }),
                    );
                }
                tool_call(format!("call-sleep-fallback-{n}"), SLEEP, serde_json::json!({}))
            }
        })
        .await;
        let fx =
            Boundary::open_baka_with_decisions_and_scheduled_tasks(mock, Some(decisions.clone()))
                .await;
        let baka_id = open_baka_on(&fx).await;

        let sent1 = send_baka(&fx, &baka_id, "create-scheduled-task").await;
        fx.wait_done(&baka_id, &sent1).await;
        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "real ScheduledTask(request.mode=create) success must bypass commitment evaluation"
        );

        let sent_spawn = send_baka(&fx, &baka_id, "spawn-bad-model-worker").await;
        fx.wait_done(&baka_id, &sent_spawn).await;
        let worker_id = created_worker
            .lock()
            .unwrap()
            .clone()
            .expect("created worker id");

        let worker_turn = fx
            .send(
                &worker_id,
                serde_json::json!({ "message": "quick-worker-finish", "backend": fx.backend() }),
            )
            .await;
        fx.wait_done(&worker_id, &worker_turn).await;
        let finished_run_id = fx
            .owner
            .durable
            .latest_run(worker_id.clone())
            .await
            .unwrap()
            .expect("worker finished run id");
        let sent2 = send_baka(
            &fx,
            &baka_id,
            &format!("business-rejected-send:{worker_id}|{finished_run_id}"),
        )
        .await;
        fx.wait_done(&baka_id, &sent2).await;
        let send_out = observed_send_output
            .lock()
            .unwrap()
            .clone()
            .expect("SessionSend tool output");
        assert!(
            send_out.contains(r#""kind":"rejected""#),
            "expected SessionSend business rejection (kind=rejected), got: {send_out}"
        );
        let evals = decisions
            .evaluate_calls
            .load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            rejected_nudged.load(std::sync::atomic::Ordering::SeqCst),
            "business-rejected SessionSend (kind=rejected) must NOT count as successful dispatch (evals={evals}, send_out={send_out})"
        );
        assert_eq!(
            decisions
                .evaluate_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );

        // Shared deadline helper: zero remaining budget short-circuits immediately.
        let status_before = decisions
            .status_calls
            .load(std::sync::atomic::Ordering::SeqCst);
        let fake_context = ToolCallContext {
            execution: maka_agent_facts::durable::ExecutionIdentity {
                session_id: baka_id,
                turn_id: "turn-zero-budget".into(),
                run_id: maka_agent_facts::durable::RunId::new(),
            },
            operation_id: "op-zero-budget".into(),
            call: maka_agent_facts::tool_call::ToolCallIdentity {
                tool_call_id: "call-zero-budget".into(),
                origin: maka_agent_facts::tool_call::ToolOrigin::Standalone,
            },
            custody: None,
        };
        assert!(
            !fx.owner
                .is_decisions_ready_for_tool(
                    &fake_context,
                    std::time::Duration::ZERO,
                    &CancellationToken::new(),
                )
                .await
        );
        assert_eq!(
            decisions
                .status_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            status_before
        );
        fx.shutdown().await;
    }

    fn effort_reply(
        choice: &str,
        p_choice: f64,
        confidence: f64,
        p_deep: f64,
        score: f64,
    ) -> BTreeMap<String, maka_workspace_api::decisions_api::Answer> {
        use maka_workspace_api::decisions_api::{
            Answer, ChoiceProbability, ChoiceValue, ScoreProbability,
        };
        let rest = (1.0 - p_choice).max(0.0) / 2.0;
        BTreeMap::from([
            (
                "effort_tier".into(),
                Answer::Choice {
                    choice: ChoiceValue::Text(choice.into()),
                    confidence,
                    probabilities: ["low", "medium", "high"]
                        .into_iter()
                        .map(|label| ChoiceProbability {
                            value: ChoiceValue::Text(label.into()),
                            probability: if label == choice { p_choice } else { rest },
                        })
                        .collect(),
                },
            ),
            (
                "needs_deep_reasoning".into(),
                Answer::Predicate {
                    probability: p_deep,
                },
            ),
            (
                "complexity_score".into(),
                Answer::Score {
                    score,
                    confidence: 0.9,
                    probabilities: vec![ScoreProbability {
                        value: 0,
                        label: "l0".into(),
                        probability: 1.0,
                    }],
                    legend: BTreeMap::new(),
                },
            ),
        ])
    }

    type EffortResponder = Arc<
        dyn Fn(&Value) -> BTreeMap<String, maka_workspace_api::decisions_api::Answer>
            + std::marker::Send
            + Sync,
    >;
    type EffortBarrier = (
        Arc<std::sync::atomic::AtomicBool>,
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
    );

    struct ScriptedEffortDecisions {
        effort_inputs: std::sync::Mutex<Vec<Value>>,
        responder: EffortResponder,
        barrier: Option<EffortBarrier>,
    }

    impl maka_host_runtime::application::Handler for ScriptedEffortDecisions {
        fn call(
            &self,
            name: String,
            input: Value,
            _context: maka_host_runtime::application::Context,
        ) -> futures_util::future::BoxFuture<'static, maka_host_runtime::application::HandlerResult>
        {
            use maka_host_runtime::application::{HandlerError, HandlerValue};
            use maka_workspace_api::decisions_api::{
                Answer, EvaluationResult, Protocol, ResultValue, Status, Usage, YES_NO_QUESTION,
            };
            use std::sync::atomic::Ordering;

            match name.as_str() {
                "status" => {
                    let status = Status {
                        available: true,
                        protocol: Some(Protocol::Jev),
                    };
                    Box::pin(async move {
                        Ok(HandlerValue::Json(
                            serde_json::to_value(status).expect("status json"),
                        ))
                    })
                }
                "evaluate" => {
                    let is_effort = input["questions"].get("effort_tier").is_some();
                    let answer_map = if is_effort {
                        self.effort_inputs
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(input.clone());
                        (self.responder)(&input)
                    } else {
                        BTreeMap::from([(
                            YES_NO_QUESTION.into(),
                            Answer::Predicate { probability: 0.05 },
                        )])
                    };
                    let barrier = if is_effort {
                        self.barrier.clone()
                    } else {
                        None
                    };
                    Box::pin(async move {
                        if let Some((armed, entered, release)) = barrier
                            && armed.swap(false, Ordering::SeqCst)
                        {
                            entered.notify_one();
                            release.notified().await;
                        }
                        let value = EvaluationResult {
                            model: "jev-latest".into(),
                            answers: answer_map,
                            usage: Usage {
                                input_tokens: 120,
                                output_tokens: 0,
                            },
                        };
                        Ok(HandlerValue::Json(
                            serde_json::to_value(ResultValue::Completed { value })
                                .expect("completed json"),
                        ))
                    })
                }
                other => {
                    let msg = format!("unexpected method {other}");
                    Box::pin(async move { Err(HandlerError::from(msg)) })
                }
            }
        }
    }

    async fn register_openai_test_connection(
        fx: &super::settings_test_support::Boundary,
        base_url: &str,
        slug: &str,
        models: &[&str],
    ) -> String {
        use maka_config::oauth::enrollment::{LoginCompletion, LoginPreparation};
        let provider = serde_json::json!({
            "packageId": "maka.providers",
            "entryId": "maka.providers",
            "scope": "profile",
            "name": "openai"
        });
        let overrides: serde_json::Map<String, Value> = models
            .iter()
            .map(|id| ((*id).to_owned(), serde_json::json!({ "codeMode": false })))
            .collect();
        let rev = fx.config.catalog().await.expect("catalog").revision;
        let maka_agent_facts::configuration::CatalogMutationResult::Committed {
            connection: Some(conn),
            ..
        } = fx
            .config
            .create_connection(
                serde_json::from_value(serde_json::json!({
                    "expectedCatalogRevision": rev,
                    "connection": {
                        "slug": slug,
                        "name": slug,
                        "provider": provider,
                        "configuration": { "baseUrl": base_url },
                        "enabled": true,
                        "enabledModelIds": models,
                        "modelOverrides": overrides,
                    }
                }))
                .expect("connection input"),
            )
            .await
            .expect("create connection")
        else {
            panic!("expected committed connection");
        };
        let LoginPreparation::Ready(login) = fx
            .config
            .prepare_oauth_login(
                serde_json::from_value(serde_json::json!({
                    "expectedCredential": null,
                    "attemptId": Uuid::new_v4(),
                    "target": {
                        "kind": "existing",
                        "expected": {
                            "connectionId": conn.connection_id,
                            "revision": conn.revision,
                            "provider": provider,
                            "slug": slug,
                            "configuration": { "baseUrl": base_url }
                        },
                        "configuration": { "baseUrl": base_url }
                    },
                    "authentication": {
                        "method": "api-key",
                        "input": { "apiKey": "effort-test-key" }
                    }
                }))
                .expect("login input"),
            )
            .await
            .expect("prepare login")
        else {
            panic!("expected ready login");
        };
        assert!(login.claim().await.expect("claim login"));
        assert!(matches!(
            login
                .complete(
                    maka_agent_facts::provider::Credential {
                        secret: "effort-test-key".into(),
                        refresh_at: None,
                    },
                    1,
                )
                .await
                .expect("complete login"),
            LoginCompletion::Committed(_)
        ));
        conn.connection_id
    }

    async fn set_dynamic_effort(fx: &super::settings_test_support::Boundary, enabled: bool) {
        let mut policy_snap = fx.config.runtime_policy().await.expect("runtime policy");
        policy_snap.policy.decisions.recommend_tools = false;
        policy_snap.policy.decisions.recommend_skills = false;
        policy_snap.policy.decisions.computer_risk = false;
        policy_snap.policy.decisions.dynamic_effort = enabled;
        fx.config
            .replace_runtime_policy(policy_snap.revision, policy_snap.policy)
            .await
            .expect("replace runtime policy");
    }

    #[tokio::test]
    async fn dynamic_effort_routes_baka_turns_with_cache_safe_configuration_update_and_safety_gate()
    {
        use super::settings_test_support::{Boundary, mock_ai, tool_call};
        use std::collections::VecDeque;

        let replies = std::sync::Mutex::new(VecDeque::from([
            // Turn 1: trivial acknowledgement -> Low.
            effort_reply("low", 0.88, 0.84, 0.02, 0.30),
            // Turn 2: complex debug turn -> raw Low overridden by high complexity score -> High.
            effort_reply("low", 0.90, 0.90, 0.15, 2.35),
            // Notification classification for baka_id (baka_wake) -> Low.
            effort_reply("low", 0.92, 0.88, 0.01, 0.20),
            // Same notification identity for another recipient (background) -> High.
            effort_reply("high", 0.95, 0.95, 0.80, 2.50),
        ]));
        let decisions = Arc::new(ScriptedEffortDecisions {
            effort_inputs: std::sync::Mutex::new(Vec::new()),
            responder: Arc::new(move |_| {
                replies
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .pop_front()
                    .expect("scripted effort reply")
            }),
            barrier: None,
        });

        let captured_bodies: Arc<std::sync::Mutex<Vec<Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_for_mock = captured_bodies.clone();
        let script = Arc::new(super::settings_test_support::Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let captured = captured_for_mock.clone();
            let raw_body = req.raw_body.clone();
            async move {
                captured
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(raw_body);
                tool_call(
                    format!("call-sleep-{n}"),
                    SLEEP,
                    serde_json::json!({
                        "reply": {
                            "messageId": format!("m-effort-{n}"),
                            "messages": [{ "text": format!("ok-{n}") }]
                        }
                    }),
                )
            }
        })
        .await;
        let base_url = mock.base_url();
        let observe_canonical: crate::model::Observation = |binding, model| {
            if matches!(binding.model.as_str(), "gpt-5.4" | "gpt-5.3-chat-latest") {
                model.ephemeral_effort = true;
            }
            None
        };
        let fx = Boundary::open_baka_with_decisions_and_observation(
            mock,
            Some(decisions.clone()),
            Some(observe_canonical),
        )
        .await;
        let conn_id = register_openai_test_connection(
            &fx,
            &base_url,
            "responses-effort-fixture",
            &["gpt-5.4", "gpt-5.3-chat-latest", "gpt-5.4-mini"],
        )
        .await;
        set_dynamic_effort(&fx, true).await;

        let baka_id = open_baka_on(&fx).await;
        let responses_backend = serde_json::json!({
            "kind": "model",
            "connectionId": conn_id,
            "modelId": "gpt-5.4",
            "thinkingLevel": "high"
        });

        // Turn 1: trivial acknowledgement -> top-level anchor stays "high", tail inserts configuration_update(low).
        let sent1 = fx
            .send(
                &baka_id,
                serde_json::json!({ "message": "OK, got it!", "backend": responses_backend }),
            )
            .await;
        fx.wait_done(&baka_id, &sent1).await;

        // Turn 2: complex debug turn -> safety gate overrides raw low to High -> no configuration_update.
        let sent2 = fx
            .send(
                &baka_id,
                serde_json::json!({
                    "message": "Debug why our distributed lock deadlocks across host restarts",
                    "backend": responses_backend
                }),
            )
            .await;
        fx.wait_done(&baka_id, &sent2).await;

        let bodies = captured_bodies
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        assert_eq!(bodies.len(), 2, "expected 2 Responses requests");
        assert_eq!(bodies[0]["reasoning"]["effort"], "high");
        assert_eq!(
            bodies[0]["input"].as_array().and_then(|arr| arr.last()),
            Some(&serde_json::json!({
                "type": "configuration_update",
                "reasoning": { "effort": "low" }
            })),
            "turn 1 must append cache-safe configuration_update(low) without mutating top-level effort"
        );
        assert_eq!(bodies[1]["reasoning"]["effort"], "high");
        assert!(
            !bodies[1]["input"]
                .as_array()
                .expect("turn 2 input array")
                .iter()
                .any(|item| item["type"] == "configuration_update"),
            "turn 2 safety-gated to High must stay on the high anchor without emitting configuration_update"
        );

        // Production notification classification keys by (recipient, identity) so two recipients
        // receiving the same worker completion identity never reuse each other's effort tier.
        let high_model = crate::model::Source::select(
            fx.config.clone(),
            fx.owner.catalog.clone(),
            fx.owner.credentials.clone(),
            maka_agent_facts::configuration::ModelSelection {
                host_root_id: None,
                connection_id: conn_id.clone(),
                model_id: "gpt-5.4".into(),
                service_tier: None,
            },
            Some(ThinkingLevel::High),
            baka_id.clone(),
            fx.owner.revision.clone(),
        )
        .await
        .expect("select high model")
        .accepted;
        let low_model = crate::model::Source::select(
            fx.config.clone(),
            fx.owner.catalog.clone(),
            fx.owner.credentials.clone(),
            maka_agent_facts::configuration::ModelSelection {
                host_root_id: None,
                connection_id: conn_id.clone(),
                model_id: "gpt-5.4".into(),
                service_tier: None,
            },
            Some(ThinkingLevel::Low),
            "other-session".into(),
            fx.owner.revision.clone(),
        )
        .await
        .expect("select low model")
        .accepted;
        let classified = fx
            .owner
            .classify_notification_efforts(vec![
                super::decisions::NotificationEffortRequest {
                    recipient: baka_id.clone(),
                    identity: "shared-notice-id".into(),
                    model: high_model,
                    origin: MessageOrigin::BakaWorker {
                        session_id: "worker-1".into(),
                        run_id: None,
                    },
                    message: "Worker finished: no errors found.".to_owned().into(),
                },
                super::decisions::NotificationEffortRequest {
                    recipient: "other-session".into(),
                    identity: "shared-notice-id".into(),
                    model: low_model,
                    origin: MessageOrigin::SessionCompletion {
                        session_id: "worker-1".into(),
                        message_id: "m-1".into(),
                    },
                    message: "Worker hit multi-constraint conflict.".to_owned().into(),
                },
            ])
            .await;
        assert_eq!(
            classified
                .get(&(baka_id.clone(), "shared-notice-id".into()))
                .map(|c| c.level),
            Some(ThinkingLevel::Low)
        );
        assert_eq!(
            classified
                .get(&("other-session".into(), "shared-notice-id".into()))
                .map(|c| c.level),
            Some(ThinkingLevel::High)
        );

        let eval_inputs = decisions
            .effort_inputs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        assert_eq!(eval_inputs.len(), 4);
        assert_eq!(eval_inputs[0]["input"]["surface"], "baka");
        assert_eq!(eval_inputs[1]["input"]["surface"], "baka");
        assert_eq!(eval_inputs[2]["input"]["surface"], "baka_wake");
        assert_eq!(eval_inputs[2]["input"]["origin"], "baka_worker");
        assert_eq!(eval_inputs[3]["input"]["surface"], "background");
        assert_eq!(eval_inputs[3]["input"]["origin"], "session_completion");

        // Zero-thinking-level catalog model (gpt-5.3-chat-latest, reasoning: false) must skip
        // dynamic effort even when ephemeral_effort is enabled on the endpoint.
        let sent_non_reasoning = fx
            .send(
                &baka_id,
                serde_json::json!({
                    "message": "Hi there",
                    "backend": {
                        "kind": "model",
                        "connectionId": conn_id,
                        "modelId": "gpt-5.3-chat-latest"
                    }
                }),
            )
            .await;
        fx.wait_done(&baka_id, &sent_non_reasoning).await;

        // Unpatched custom-baseUrl OpenAI model (ephemeral_effort=false) must skip dynamic effort.
        let sent_relay = fx
            .send(
                &baka_id,
                serde_json::json!({
                    "message": "Ping",
                    "backend": {
                        "kind": "model",
                        "connectionId": conn_id,
                        "modelId": "gpt-5.4-mini",
                        "thinkingLevel": "high"
                    }
                }),
            )
            .await;
        fx.wait_done(&baka_id, &sent_relay).await;

        // Disabling dynamic_effort emits zero additional effort evaluations and no configuration_update.
        set_dynamic_effort(&fx, false).await;
        let sent3 = fx
            .send(
                &baka_id,
                serde_json::json!({ "message": "Thanks!", "backend": responses_backend }),
            )
            .await;
        fx.wait_done(&baka_id, &sent3).await;
        assert_eq!(
            decisions
                .effort_inputs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .len(),
            4,
            "zero-level, non-canonical, and dynamic_effort=false turns must not issue effort evaluations"
        );
        let bodies_after = captured_bodies
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        assert_eq!(bodies_after.len(), 5);
        for (idx, body) in bodies_after[2..].iter().enumerate() {
            assert!(
                !body["input"]
                    .as_array()
                    .expect("turn input array")
                    .iter()
                    .any(|item| item["type"] == "configuration_update"),
                "turn {} must not emit configuration_update",
                idx + 3
            );
        }

        fx.shutdown().await;
    }

    #[tokio::test]
    async fn notification_effort_classification_releases_producer_and_goal_gates() {
        use super::settings_test_support::{Boundary, mock_ai, reply, tool_call};
        use maka_agent_state::queue::{Placement as QueuePlacement, RequestId};
        use sha2::{Digest, Sha256};
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::sync::Notify;

        let armed = Arc::new(AtomicBool::new(false));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let decisions = Arc::new(ScriptedEffortDecisions {
            effort_inputs: std::sync::Mutex::new(Vec::new()),
            responder: Arc::new(|input| {
                // Return distinct tiers per surface so two recipients for the same worker run
                // deterministically prove (recipient, identity) isolation.
                if input["input"]["surface"] == "background" {
                    effort_reply("high", 0.94, 0.94, 0.80, 2.40)
                } else {
                    effort_reply("low", 0.92, 0.92, 0.02, 0.25)
                }
            }),
            barrier: Some((armed.clone(), entered.clone(), release.clone())),
        });

        let script = Arc::new(super::settings_test_support::Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let has_sleep = req.raw_body["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["name"] == SLEEP));
            async move {
                if has_sleep {
                    tool_call(
                        format!("call-sleep-{n}"),
                        SLEEP,
                        serde_json::json!({
                            "reply": {
                                "messageId": format!("m-lock-free-{n}"),
                                "messages": [{ "text": format!("ok-{n}") }]
                            }
                        }),
                    )
                } else {
                    reply(&format!("worker-ok-{n}"))
                }
            }
        })
        .await;
        let base_url = mock.base_url();
        let observe_canonical: crate::model::Observation = |binding, model| {
            if binding.model == "gpt-5.4" {
                model.ephemeral_effort = true;
            }
            None
        };
        let fx = Boundary::open_baka_with_decisions_and_observation(
            mock,
            Some(decisions.clone()),
            Some(observe_canonical),
        )
        .await;
        let conn_id = register_openai_test_connection(
            &fx,
            &base_url,
            "lock-free-effort-fixture",
            &["gpt-5.4"],
        )
        .await;

        let baka_id = open_baka_on(&fx).await;
        let gpt_high_backend = serde_json::json!({
            "kind": "model",
            "connectionId": conn_id,
            "modelId": "gpt-5.4",
            "thinkingLevel": "high"
        });
        let gpt_low_backend = serde_json::json!({
            "kind": "model",
            "connectionId": conn_id,
            "modelId": "gpt-5.4",
            "thinkingLevel": "low"
        });
        let seed_turn = fx
            .send(
                &baka_id,
                serde_json::json!({ "message": "Seed baka route", "backend": gpt_high_backend }),
            )
            .await;
        fx.wait_done(&baka_id, &seed_turn).await;
        let baka_run = fx
            .owner
            .durable
            .latest_run(baka_id.clone())
            .await
            .expect("latest baka run")
            .expect("baka run id");
        let baka_view = fx
            .owner
            .durable
            .frontier(baka_run)
            .await
            .expect("baka frontier");
        let baka_session = fx.owner.session(&baka_id).await.expect("baka session");
        let base_stored_cfg = fx
            .owner
            .store
            .get_session::<StoredSessionConfiguration>(&baka_id)
            .await
            .expect("read stored baka session")
            .expect("baka session exists")
            .configuration;

        let spawn_child_session = |title: &str| {
            let id = format!("{}{}", fx.owner.prefix, Uuid::new_v4().simple());
            let mut cfg = base_stored_cfg.clone();
            cfg.title = title.into();
            cfg.parent_session_id = Some(baka_id.clone());
            let store = fx.owner.store.clone();
            async move {
                store
                    .create_session(&id, &id, &cfg, 1_000)
                    .await
                    .expect("create child session");
                id
            }
        };

        let read_queued_effort = |session_id: String, identity: RequestId| {
            let durable = fx.owner.durable.clone();
            async move {
                let entry = durable
                    .queue()
                    .entry(session_id.clone(), identity.clone())
                    .await
                    .expect("queue entry")
                    .expect("notification enqueued");
                let bytes = durable
                    .queue()
                    .content(session_id, identity, entry.request.source)
                    .await
                    .expect("source bytes");
                let source: maka_agent_facts::message::RootSourceMessage =
                    serde_json::from_slice(&bytes).expect("source json");
                source
                    .message
                    .content
                    .turn_recommendations
                    .and_then(|r| r.thinking_level)
            }
        };

        // Subtest 1: Real background start_baka_wake classifies outside producer_gate and goals.gate.
        // Commit the watch and enable dynamic effort before the worker runs so RunFinished always
        // wakes start_baka_wake (baka.storage.batch does not emit CommitTopic::BakaWatches).
        let worker_wake = spawn_child_session("Wake Worker").await;
        let healthy_watch = fx
            .owner
            .baka
            .watch_mutation(&worker_wake)
            .await
            .expect("watch mutation");
        {
            let _pause_producer = fx.owner.producer_gate.lock().await;
            fx.owner
                .baka
                .storage
                .batch(vec![healthy_watch])
                .await
                .expect("commit watch");
            set_dynamic_effort(&fx, true).await;
            armed.store(true, Ordering::SeqCst);
        }
        let worker_off_backend = serde_json::json!({
            "kind": "model",
            "connectionId": conn_id,
            "modelId": "gpt-5.4",
            "thinkingLevel": "off"
        });
        let wake_sent = fx
            .send(
                &worker_wake,
                serde_json::json!({ "message": "Worker done", "backend": worker_off_backend }),
            )
            .await;
        fx.wait_done(&worker_wake, &wake_sent).await;
        let worker_wake_run = fx
            .owner
            .durable
            .latest_run(worker_wake.clone())
            .await
            .expect("latest worker run")
            .expect("worker run id");

        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("background baka wake entered effort evaluation");
        {
            let _producer =
                tokio::time::timeout(Duration::from_millis(250), fx.owner.producer_gate.lock())
                    .await
                    .expect("producer_gate must not be held during baka wake Decision HTTP");
            let _goal =
                tokio::time::timeout(Duration::from_millis(250), fx.owner.goals.gate.lock())
                    .await
                    .expect("goals.gate must not be held during baka wake Decision HTTP");
        }
        release.notify_one();

        let wake_identity = RequestId(
            hex::encode(Sha256::digest(
                format!("baka-worker/{worker_wake}/{worker_wake_run}").as_bytes(),
            ))[..32]
                .to_owned(),
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while fx
                .owner
                .durable
                .queue()
                .entry(baka_id.clone(), wake_identity.clone())
                .await
                .expect("queue poll")
                .is_none()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("healthy wake notification enqueued despite corrupt watch");
        assert_eq!(
            read_queued_effort(baka_id.clone(), wake_identity).await,
            Some(ThinkingLevel::Low)
        );
        fx.wait_idle(&baka_id).await;
        assert_eq!(
            decisions
                .effort_inputs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .len(),
            1,
            "expected exactly 1 effort evaluation for baka wake"
        );

        // Subtest 2: Real background completion delivery classifies outside producer_gate and
        // goals.gate, isolates (recipient, identity) across two recipients watching the same run,
        // and does not let a broken recipient route starve healthy deliveries.
        set_dynamic_effort(&fx, false).await;
        let other_recipient = spawn_child_session("Other Recipient").await;
        let other_seed = fx
            .send(
                &other_recipient,
                serde_json::json!({ "message": "Seed other", "backend": gpt_low_backend }),
            )
            .await;
        fx.wait_done(&other_recipient, &other_seed).await;
        let other_run = fx
            .owner
            .durable
            .latest_run(other_recipient.clone())
            .await
            .expect("other run")
            .expect("other run id");
        let other_view = fx
            .owner
            .durable
            .frontier(other_run)
            .await
            .expect("other view");
        let other_session = fx
            .owner
            .session(&other_recipient)
            .await
            .expect("other session");
        // Give bad_recipient its own completed run so pair eligibility passes and delivery hits
        // the broken route Err path rather than being retired early for mismatched source.session_id.
        let bad_recipient = spawn_child_session("Broken Route Recipient").await;
        let bad_seed = fx
            .send(
                &bad_recipient,
                serde_json::json!({ "message": "Seed bad recipient", "backend": gpt_high_backend }),
            )
            .await;
        fx.wait_done(&bad_recipient, &bad_seed).await;
        let bad_run = fx
            .owner
            .durable
            .latest_run(bad_recipient.clone())
            .await
            .expect("bad run")
            .expect("bad run id");
        let bad_view = fx.owner.durable.frontier(bad_run).await.expect("bad view");
        let bad_session = fx.owner.session(&bad_recipient).await.expect("bad session");

        // Order retire_recipient < canary_recipient lexicographically so next_completion_batch
        // always processes retire_recipient in Batch 1 (hitting the barrier and skipping on Pass 2)
        // before Batch 2 delivers canary_recipient as a deterministic Pass 2 completion fence.
        let (retire_recipient, canary_recipient) = {
            let first = spawn_child_session("Subtest 3 Recipient A").await;
            let second = spawn_child_session("Subtest 3 Recipient B").await;
            if first < second {
                (first, second)
            } else {
                (second, first)
            }
        };
        let retire_seed = fx
            .send(
                &retire_recipient,
                serde_json::json!({ "message": "Seed retire recipient", "backend": gpt_high_backend }),
            )
            .await;
        fx.wait_done(&retire_recipient, &retire_seed).await;
        let retire_run = fx
            .owner
            .durable
            .latest_run(retire_recipient.clone())
            .await
            .expect("retire run")
            .expect("retire run id");
        let retire_view = fx
            .owner
            .durable
            .frontier(retire_run)
            .await
            .expect("retire view");
        let retire_session = fx
            .owner
            .session(&retire_recipient)
            .await
            .expect("retire session");
        let canary_seed = fx
            .send(
                &canary_recipient,
                serde_json::json!({ "message": "Seed canary recipient", "backend": gpt_low_backend }),
            )
            .await;
        fx.wait_done(&canary_recipient, &canary_seed).await;
        let canary_run = fx
            .owner
            .durable
            .latest_run(canary_recipient.clone())
            .await
            .expect("canary run")
            .expect("canary run id");
        let canary_view = fx
            .owner
            .durable
            .frontier(canary_run)
            .await
            .expect("canary view");
        let canary_session = fx
            .owner
            .session(&canary_recipient)
            .await
            .expect("canary session");

        let worker_comp = spawn_child_session("Completion Worker").await;
        let comp_sent = fx
            .send(
                &worker_comp,
                serde_json::json!({ "message": "Completion work", "backend": gpt_high_backend }),
            )
            .await;
        fx.wait_done(&worker_comp, &comp_sent).await;
        let comp_run = fx
            .owner
            .durable
            .latest_run(worker_comp.clone())
            .await
            .expect("latest comp run")
            .expect("comp run id");
        let comp_msg_id = comp_sent["messageId"]
            .as_str()
            .expect("completion messageId");

        {
            let _pause_producer = fx.owner.producer_gate.lock().await;
            set_dynamic_effort(&fx, true).await;
            armed.store(true, Ordering::SeqCst);
            // Broken route recipient + baka_id (High -> Low) + other_recipient (Low -> High) on same run.
            fx.owner
                .store
                .register_message_completion(
                    &fx.owner.prefix,
                    &worker_comp,
                    comp_msg_id,
                    &bad_recipient,
                    serde_json::json!({
                        "source": {
                            "sessionId": bad_recipient,
                            "turnId": bad_view.spec.turn_id,
                            "runId": bad_run,
                        },
                        "model": {
                            "connectionId": "missing-connection-id",
                            "modelId": "gpt-5.4",
                            "thinkingLevel": "high",
                        },
                        "workspace": bad_session.configuration.workspace,
                        "binding": bad_session.configuration.binding,
                    }),
                )
                .await
                .expect("register broken completion");
            fx.owner
                .store
                .register_message_completion(
                    &fx.owner.prefix,
                    &worker_comp,
                    comp_msg_id,
                    &baka_id,
                    serde_json::json!({
                        "source": {
                            "sessionId": baka_id,
                            "turnId": baka_view.spec.turn_id,
                            "runId": baka_run,
                        },
                        "model": {
                            "connectionId": conn_id,
                            "modelId": "gpt-5.4",
                            "thinkingLevel": "high",
                        },
                        "workspace": baka_session.configuration.workspace,
                        "binding": baka_session.configuration.binding,
                    }),
                )
                .await
                .expect("register baka completion");
            fx.owner
                .store
                .register_message_completion(
                    &fx.owner.prefix,
                    &worker_comp,
                    comp_msg_id,
                    &other_recipient,
                    serde_json::json!({
                        "source": {
                            "sessionId": other_recipient,
                            "turnId": other_view.spec.turn_id,
                            "runId": other_run,
                        },
                        "model": {
                            "connectionId": conn_id,
                            "modelId": "gpt-5.4",
                            "thinkingLevel": "low",
                        },
                        "workspace": other_session.configuration.workspace,
                        "binding": other_session.configuration.binding,
                    }),
                )
                .await
                .expect("register other completion");
        }

        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("background completion delivery entered effort evaluation");
        {
            let _producer =
                tokio::time::timeout(Duration::from_millis(250), fx.owner.producer_gate.lock())
                    .await
                    .expect("producer_gate must not be held during completion Decision HTTP");
            let _goal =
                tokio::time::timeout(Duration::from_millis(250), fx.owner.goals.gate.lock())
                    .await
                    .expect("goals.gate must not be held during completion Decision HTTP");
        }
        release.notify_one();

        let comp_identity = RequestId(crate::owner::completions::finished_run_identity(
            &worker_comp,
            comp_run,
        ));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let baka_ready = fx
                    .owner
                    .durable
                    .queue()
                    .entry(baka_id.clone(), comp_identity.clone())
                    .await
                    .expect("baka queue poll")
                    .is_some();
                let other_ready = fx
                    .owner
                    .durable
                    .queue()
                    .entry(other_recipient.clone(), comp_identity.clone())
                    .await
                    .expect("other queue poll")
                    .is_some();
                if baka_ready && other_ready {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("both healthy recipients must receive completions");
        assert_eq!(
            read_queued_effort(baka_id.clone(), comp_identity.clone()).await,
            Some(ThinkingLevel::Low)
        );
        assert_eq!(
            read_queued_effort(other_recipient.clone(), comp_identity.clone()).await,
            Some(ThinkingLevel::High)
        );
        assert!(
            fx.owner
                .store
                .has_message_completions(&fx.owner.prefix, &worker_comp, &bad_recipient)
                .await
                .expect("check broken recipient watch"),
            "broken recipient route must hit the deferred error path instead of retiring early"
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(bad_recipient.clone(), comp_identity.clone())
                .await
                .expect("bad recipient queue")
                .is_none()
        );
        assert_eq!(
            decisions
                .effort_inputs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .len(),
            3,
            "expected exactly 3 effort evaluations (1 baka wake + 2 healthy completion recipients)"
        );
        fx.wait_idle(&baka_id).await;
        fx.wait_idle(&other_recipient).await;

        // Subtest 3: Retiring a caller's completions while producer_gate is released for external
        // Decision I/O must prevent Pass 2 of that same pass from re-enqueuing the retired watch.
        // Drive this through the single background completion delivery loop with a same-batch
        // canary recipient so Pass 2 completion is observed without racing a manual pass.
        {
            let _pause_producer = fx.owner.producer_gate.lock().await;
            fx.owner
                .retire_caller_completions(&bad_recipient)
                .await
                .expect("retire broken recipient from subtest 2");
            armed.store(true, Ordering::SeqCst);
            fx.owner
                .store
                .register_message_completion(
                    &fx.owner.prefix,
                    &worker_comp,
                    comp_msg_id,
                    &retire_recipient,
                    serde_json::json!({
                        "source": {
                            "sessionId": retire_recipient,
                            "turnId": retire_view.spec.turn_id,
                            "runId": retire_run,
                        },
                        "model": {
                            "connectionId": conn_id,
                            "modelId": "gpt-5.4",
                            "thinkingLevel": "high",
                        },
                        "workspace": retire_session.configuration.workspace,
                        "binding": retire_session.configuration.binding,
                    }),
                )
                .await
                .expect("register retire completion");
            fx.owner
                .store
                .register_message_completion(
                    &fx.owner.prefix,
                    &worker_comp,
                    comp_msg_id,
                    &canary_recipient,
                    serde_json::json!({
                        "source": {
                            "sessionId": canary_recipient,
                            "turnId": canary_view.spec.turn_id,
                            "runId": canary_run,
                        },
                        "model": {
                            "connectionId": conn_id,
                            "modelId": "gpt-5.4",
                            "thinkingLevel": "low",
                        },
                        "workspace": canary_session.configuration.workspace,
                        "binding": canary_session.configuration.binding,
                    }),
                )
                .await
                .expect("register canary completion");
        }
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("retire completion entered effort evaluation");
        fx.owner
            .retire_caller_completions(&retire_recipient)
            .await
            .expect("retire caller completions while unlocked");
        let mut queue_commits = fx
            .owner
            .store
            .subscribe_topic(maka_event_log::CommitTopic::Queue);
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                queue_commits.borrow_and_update();
                if fx
                    .owner
                    .durable
                    .queue()
                    .entry(canary_recipient.clone(), comp_identity.clone())
                    .await
                    .expect("canary queue entry")
                    .is_some()
                {
                    break;
                }
                queue_commits
                    .changed()
                    .await
                    .expect("queue commit topic stays open");
            }
        })
        .await
        .expect("canary completion must be enqueued by Pass 2");
        assert_eq!(
            read_queued_effort(canary_recipient.clone(), comp_identity.clone()).await,
            Some(ThinkingLevel::High)
        );
        assert_eq!(
            decisions
                .effort_inputs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .len(),
            5,
            "expected retire pass to run Pass 1 classification for both watches before Pass 2 skipped retired watch"
        );
        assert!(
            fx.owner
                .durable
                .queue()
                .entry(retire_recipient.clone(), comp_identity)
                .await
                .expect("retire queue entry")
                .is_none(),
            "retired completion watch must not be re-enqueued by Pass 2"
        );
        fx.wait_idle(&canary_recipient).await;

        // Subtest 4: Anchor/model drift between classification and commit discards stale effort.
        let high_model = crate::model::Source::select(
            fx.config.clone(),
            fx.owner.catalog.clone(),
            fx.owner.credentials.clone(),
            maka_agent_facts::configuration::ModelSelection {
                host_root_id: None,
                connection_id: conn_id.clone(),
                model_id: "gpt-5.4".into(),
                service_tier: None,
            },
            Some(ThinkingLevel::High),
            baka_id.clone(),
            fx.owner.revision.clone(),
        )
        .await
        .expect("select high model")
        .accepted;
        let drifted_low_model = crate::model::Source::select(
            fx.config.clone(),
            fx.owner.catalog.clone(),
            fx.owner.credentials.clone(),
            maka_agent_facts::configuration::ModelSelection {
                host_root_id: None,
                connection_id: conn_id,
                model_id: "gpt-5.4".into(),
                service_tier: None,
            },
            Some(ThinkingLevel::Low),
            baka_id.clone(),
            fx.owner.revision.clone(),
        )
        .await
        .expect("select low model")
        .accepted;
        let stale_classification = super::decisions::ClassifiedNotificationEffort {
            level: ThinkingLevel::High,
            model: drifted_low_model,
        };
        let route = super::notifications::ReturnRoute::new(
            high_model,
            baka_session.configuration.workspace.clone(),
            baka_session.configuration.binding,
        );
        let drift_id = "drift-guard-notice";
        fx.owner
            .prepare_notification_checked(
                &baka_id,
                &route,
                drift_id,
                |_| "Route anchor drifted since classification.".into(),
                MessageOrigin::BakaWorker {
                    session_id: worker_wake,
                    run_id: Some(worker_wake_run),
                },
                QueuePlacement::Followup,
                None,
                Some(&stale_classification),
                maka_agent_facts::durable::UnixMillis(2_000),
            )
            .await
            .expect("prepare drifted notification")
            .expect("prepared drifted request");
        assert_eq!(
            read_queued_effort(baka_id.clone(), RequestId(drift_id.into())).await,
            None,
            "stale effort classification must be discarded when anchor/model drifted"
        );

        fx.shutdown().await;
    }

    #[tokio::test]
    async fn run_baka_wake_pass_delivers_healthy_wake_when_pass1_records_unreadable_error() {
        use super::settings_test_support::{Boundary, mock_ai, reply, tool_call};
        use maka_agent_state::queue::RequestId;
        use sha2::{Digest, Sha256};
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Fail the second wake route resolution during Pass 1 (simulating an unreadable backend
        // on one candidate in the batch) while letting Pass 1's first candidate and Pass 2 succeed.
        static FAIL_ROUTE_ON_CALL: AtomicUsize = AtomicUsize::new(0);
        static ROUTE_CALLS: AtomicUsize = AtomicUsize::new(0);
        let observe_unreadable_on_second: crate::model::Observation = |binding, model| {
            if binding.model == "gpt-5.4" {
                model.ephemeral_effort = true;
                let fail_on = FAIL_ROUTE_ON_CALL.load(Ordering::SeqCst);
                if fail_on > 0 && ROUTE_CALLS.fetch_add(1, Ordering::SeqCst) + 1 == fail_on {
                    FAIL_ROUTE_ON_CALL.store(0, Ordering::SeqCst);
                    model.info.capabilities.get_or_insert_default().chat = Some(false);
                }
            }
            None
        };

        let decisions = Arc::new(ScriptedEffortDecisions {
            effort_inputs: std::sync::Mutex::new(Vec::new()),
            responder: Arc::new(|_| effort_reply("low", 0.92, 0.92, 0.02, 0.20)),
            barrier: None,
        });
        let script = Arc::new(super::settings_test_support::Script::default());
        let mock = mock_ai(script, move |_script, req, n| {
            let has_sleep = req.raw_body["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["name"] == SLEEP));
            async move {
                if has_sleep {
                    tool_call(
                        format!("call-sleep-{n}"),
                        SLEEP,
                        serde_json::json!({
                            "reply": {
                                "messageId": format!("m-unreadable-{n}"),
                                "messages": [{ "text": format!("ok-{n}") }]
                            }
                        }),
                    )
                } else {
                    reply(&format!("worker-ok-{n}"))
                }
            }
        })
        .await;
        let base_url = mock.base_url();
        let fx = Boundary::open_baka_with_decisions_and_observation(
            mock,
            Some(decisions.clone()),
            Some(observe_unreadable_on_second),
        )
        .await;
        let conn_id = register_openai_test_connection(
            &fx,
            &base_url,
            "unreadable-wake-fixture",
            &["gpt-5.4"],
        )
        .await;
        let baka_id = open_baka_on(&fx).await;
        let gpt_backend = serde_json::json!({
            "kind": "model",
            "connectionId": conn_id,
            "modelId": "gpt-5.4",
            "thinkingLevel": "high"
        });
        let seed_turn = fx
            .send(
                &baka_id,
                serde_json::json!({ "message": "Seed baka", "backend": gpt_backend }),
            )
            .await;
        fx.wait_done(&baka_id, &seed_turn).await;
        let base_stored_cfg = fx
            .owner
            .store
            .get_session::<StoredSessionConfiguration>(&baka_id)
            .await
            .expect("stored baka")
            .expect("baka exists")
            .configuration;

        let mut workers = Vec::new();
        for (idx, title) in ["Worker A", "Worker B"].into_iter().enumerate() {
            let id = format!("{}{:032x}", fx.owner.prefix, idx + 1);
            let mut cfg = base_stored_cfg.clone();
            cfg.title = title.into();
            cfg.parent_session_id = Some(baka_id.clone());
            fx.owner
                .store
                .create_session(&id, &id, &cfg, 1_000)
                .await
                .expect("create worker");
            let sent = fx
                .send(
                    &id,
                    serde_json::json!({ "message": format!("Work {title}"), "backend": gpt_backend }),
                )
                .await;
            fx.wait_done(&id, &sent).await;
            let run = fx
                .owner
                .durable
                .latest_run(id.clone())
                .await
                .expect("worker run")
                .expect("worker run id");
            workers.push((id, run));
        }

        // Stop the background baka wake loop before driving run_baka_wake_pass() directly so it
        // cannot contend on producer_gate or consume the injected Pass 1 route failure.
        fx.owner.stop_baka_wake().await;
        set_dynamic_effort(&fx, true).await;
        let mut mutations = Vec::new();
        for (worker, _) in &workers {
            mutations.push(
                fx.owner
                    .baka
                    .watch_mutation(worker)
                    .await
                    .expect("watch mutation"),
            );
        }
        fx.owner
            .baka
            .storage
            .batch(mutations)
            .await
            .expect("commit watches");

        // Each Source::select invokes model_observation twice (resolve + prepare_with), so
        // call #4 hits prepare_with for the second worker in Pass 1 while worker 1 succeeds.
        ROUTE_CALLS.store(0, Ordering::SeqCst);
        FAIL_ROUTE_ON_CALL.store(4, Ordering::SeqCst);
        let result = fx.owner.run_baka_wake_pass().await;
        let err = result.expect_err("Pass 1 unreadable backend error must be preserved");
        assert!(
            err.contains("backend for "),
            "expected unreadable backend error, got: {err}"
        );

        // Even though Pass 1 recorded an unreadable error on Worker B, Worker A was still
        // classified outside producer_gate and delivered in Pass 2 with ThinkingLevel::Low.
        let (worker_a, run_a) = &workers[0];
        let identity_a = RequestId(
            hex::encode(Sha256::digest(
                format!("baka-worker/{worker_a}/{run_a}").as_bytes(),
            ))[..32]
                .to_owned(),
        );
        let entry_a = fx
            .owner
            .durable
            .queue()
            .entry(baka_id.clone(), identity_a.clone())
            .await
            .expect("queue entry A")
            .expect("healthy Worker A must be enqueued despite Pass 1 unreadable error");
        let bytes_a = fx
            .owner
            .durable
            .queue()
            .content(baka_id.clone(), identity_a, entry_a.request.source)
            .await
            .expect("source bytes A");
        let source_a: maka_agent_facts::message::RootSourceMessage =
            serde_json::from_slice(&bytes_a).expect("source json A");
        assert_eq!(
            source_a
                .message
                .content
                .turn_recommendations
                .as_ref()
                .and_then(|r| r.thinking_level),
            Some(ThinkingLevel::Low)
        );
        assert!(
            !decisions
                .effort_inputs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_empty(),
            "healthy Worker A must have been classified via Decisions API"
        );

        fx.wait_idle(&baka_id).await;
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn baka_sleep_allows_pending_completion_on_interrupt_resume_runtimes_and_rejects_on_steerable_runtimes()
     {
        use super::settings_test_support::{Boundary, Script, mock_ai, reply};
        use maka_agent_facts::{
            durable::{
                ExecutionIdentity, ExternalTaskId, FactId, RunId, RunSpec, SCHEMA_VERSION, Trigger,
                UnixMillis,
            },
            executor::{Selection as ExecutorSelection, Settings as ExecutorSettings},
            input::{DeliveredMessage, MessageInput, RunInput},
            message::{MessageDisposition, MessageOrigin, Placement, RootSourceMessage},
            tool_call::{ToolCallIdentity, ToolOrigin},
        };
        use maka_agent_state::{
            Admission, ContentBlob,
            queue::{
                Placement as QueuePlacement, PreparedEnqueue, PreparedRequest, QueueCommand,
                QueueEdit, RequestId,
            },
        };

        let mock = mock_ai(Arc::new(Script::default()), move |_, _, _| async move {
            reply("unused")
        })
        .await;
        let external_config = serde_json::json!({
            "runtimes": {
                "antigravity": true,
                "codex": true,
                "claude": false
            },
            "acpAgents": {
                "custom-acp": {
                    "name": "Custom ACP",
                    "enabled": true,
                    "executable": "/bin/true"
                }
            }
        });
        struct StubRootRouter;
        impl maka_host_runtime::application::RootRouter for StubRootRouter {
            fn call<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: &'a str,
                _: serde_json::Value,
                _: maka_host_runtime::application::Attachments,
                _: Option<Uuid>,
            ) -> futures_util::future::BoxFuture<
                'a,
                Result<serde_json::Value, maka_host_runtime::application::RootCallError>,
            > {
                Box::pin(async {
                    Err(maka_host_runtime::application::RootCallError::Unavailable(
                        "unused".into(),
                    ))
                })
            }
        }

        let fx = Boundary::open_baka_with_external_and_router(
            mock,
            Some(external_config),
            Arc::new(StubRootRouter),
        )
        .await;
        let baka_id = open_baka_on(&fx).await;
        fx.owner.stop_baka_wake().await;
        let session = fx.owner.session(&baka_id).await.expect("baka session");
        let external_owner = fx
            .owner
            .executors
            .local_external_owner()
            .expect("external owner enabled");

        struct Case<'a> {
            label: &'a str,
            host_root_id: Option<&'a str>,
            runtime: Option<&'a str>,
            acp_protocol: Option<u8>,
            expect_rejected: bool,
        }
        let cases = [
            Case {
                label: "local_antigravity",
                host_root_id: None,
                runtime: Some("antigravity"),
                acp_protocol: None,
                expect_rejected: false,
            },
            Case {
                label: "local_custom_acp_v1",
                host_root_id: None,
                runtime: Some("custom-acp"),
                acp_protocol: Some(1),
                expect_rejected: false,
            },
            Case {
                label: "local_custom_acp_v2",
                host_root_id: None,
                runtime: Some("custom-acp"),
                acp_protocol: Some(2),
                expect_rejected: true,
            },
            Case {
                label: "local_codex",
                host_root_id: None,
                runtime: Some("codex"),
                acp_protocol: None,
                expect_rejected: true,
            },
            Case {
                label: "local_model",
                host_root_id: None,
                runtime: None,
                acp_protocol: None,
                expect_rejected: true,
            },
            Case {
                label: "remote_antigravity",
                host_root_id: Some("peer-1"),
                runtime: Some("antigravity"),
                acp_protocol: None,
                expect_rejected: false,
            },
            Case {
                label: "remote_custom_acp_legacy",
                host_root_id: Some("peer-1"),
                runtime: Some("custom-acp"),
                acp_protocol: None,
                expect_rejected: false,
            },
            Case {
                label: "remote_custom_acp_v1",
                host_root_id: Some("peer-1"),
                runtime: Some("custom-acp"),
                acp_protocol: Some(1),
                expect_rejected: false,
            },
            Case {
                label: "remote_custom_acp_v2",
                host_root_id: Some("peer-1"),
                runtime: Some("custom-acp"),
                acp_protocol: Some(2),
                expect_rejected: true,
            },
            Case {
                label: "remote_codex",
                host_root_id: Some("peer-1"),
                runtime: Some("codex"),
                acp_protocol: None,
                expect_rejected: true,
            },
        ];

        let mut at_ms = 10_000i64;
        for Case {
            label,
            host_root_id,
            runtime,
            acp_protocol,
            expect_rejected,
        } in cases
        {
            at_ms += 1_000;
            let run = RunId::new();
            let turn_id = format!("t-{label}-{}", Uuid::new_v4());
            let empty = ContentBlob::json(&serde_json::json!({})).expect("empty blob");
            let prompt = MessageInput::from(format!("prompt for {label}"));
            let prompt_source = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: format!("m-prompt-{label}"),
                    submitted_content_digest: prompt.content_digest().expect("digest"),
                    content: prompt.clone(),
                    origin: None,
                },
                unprepared_content: prompt.clone(),
                submitted_placement: Placement::CurrentTurn,
                disposition: MessageDisposition::Steering,
                submitted_intent: None,
                from_channel: false,
            };
            let input_blob = ContentBlob::json(&RunInput::Message {
                content: prompt,
                request_fingerprint: None,
                source_messages: vec![prompt_source],
            })
            .expect("input blob");

            let (backend_json, extra_blobs) = match runtime {
                Some(runtime_name) => {
                    let selection = ExecutorSelection {
                        host_root_id: host_root_id.map(str::to_owned),
                        executor: "external".into(),
                        settings: ExecutorSettings {
                            runtime: Some(runtime_name.into()),
                            ..Default::default()
                        },
                    };
                    let accepted = fx
                        .owner
                        .executors
                        .select(selection.clone())
                        .expect("select external executor")
                        .accepted;
                    let descriptor = ContentBlob::json(&accepted).expect("descriptor blob");
                    (
                        serde_json::json!({
                            "kind": "executor",
                            "selection": selection,
                            "descriptor": descriptor.reference()
                        }),
                        vec![descriptor],
                    )
                }
                None => {
                    let model_desc = ContentBlob::json(&serde_json::json!({
                        "provider": "mock",
                        "model": "mock-model"
                    }))
                    .expect("model descriptor");
                    (
                        serde_json::json!({
                            "kind": "model",
                            "binding": {
                                "connection_id": "mock",
                                "connection_slug": "mock",
                                "model": "mock-model"
                            },
                            "descriptor": model_desc.reference()
                        }),
                        vec![model_desc],
                    )
                }
            };

            let spec: RunSpec = serde_json::from_value(serde_json::json!({
                "schemaVersion": SCHEMA_VERSION,
                "sessionId": baka_id,
                "owner": fx.owner.run_owner(),
                "turnId": turn_id,
                "origin": { "kind": "local" },
                "trigger": { "kind": "message", "message_id": format!("m-prompt-{label}") },
                "workspace": session.configuration.workspace.path,
                "permissionBasis": session.configuration.permission_basis(),
                "permissionCeiling": {
                    "sandbox": { "kind": "disabled" },
                    "approval": { "kind": "never" }
                },
                "backend": backend_json,
                "collaboration": "agent",
                "language": "en",
                "toolDiscovery": false,
                "memoryAdmission": "disabled",
                "automaticMemoryEpoch": null,
                "systemPrompt": empty.reference(),
                "toolSelection": empty.reference(),
                "input": input_blob.reference(),
                "budget": { "retries": 0 }
            }))
            .expect("construct RunSpec");

            let mut blobs = vec![input_blob, empty.clone()];
            blobs.extend(extra_blobs.clone());
            fx.owner
                .durable
                .admit(Admission::with_identity(
                    run,
                    spec.clone(),
                    UnixMillis(at_ms),
                    blobs,
                ))
                .await
                .expect("admit live caller run");

            if let Some(version) = acp_protocol {
                external_owner.set_active_acp_protocol(run, version);
            }

            // Enqueue a genuine Placement::Completion targeting this live caller run so SQLite
            // populates target_run = Some(run) on the pending completion row.
            let comp_text = MessageInput::from(format!("worker completed for {label}"));
            let comp_msg_id = format!("m-comp-{label}");
            let comp_source = RootSourceMessage {
                message: DeliveredMessage {
                    message_id: comp_msg_id.clone(),
                    submitted_content_digest: comp_text.content_digest().expect("digest"),
                    content: comp_text.clone(),
                    origin: Some(MessageOrigin::SessionCompletion {
                        session_id: format!("worker-{label}"),
                        message_id: format!("w-msg-{label}"),
                    }),
                },
                unprepared_content: comp_text.clone(),
                submitted_placement: Placement::NextTurn,
                disposition: MessageDisposition::Followup,
                submitted_intent: None,
                from_channel: false,
            };
            let comp_source_blob = ContentBlob::json(&comp_source).expect("comp source");
            let comp_input_blob = ContentBlob::json(&RunInput::Message {
                content: comp_text,
                request_fingerprint: None,
                source_messages: vec![comp_source],
            })
            .expect("comp input");
            let comp_resources_blob =
                ContentBlob::json(&Vec::<serde_json::Value>::new()).expect("comp resources");
            let comp_req_id = RequestId(format!("req-comp-{label}"));
            let mut comp_spec = spec.clone();
            comp_spec.turn_id = format!("t-comp-{label}-{}", Uuid::new_v4());
            comp_spec.trigger = Trigger::Message {
                message_id: comp_msg_id.clone(),
            };
            comp_spec.input = comp_input_blob.reference().clone();

            let expected_revision = fx
                .owner
                .durable
                .queue()
                .revision(baka_id.clone())
                .await
                .expect("queue revision");
            let mut enqueue_blobs = vec![
                comp_source_blob.clone(),
                comp_input_blob.clone(),
                comp_resources_blob.clone(),
                empty.clone(),
            ];
            enqueue_blobs.extend(extra_blobs);
            let prepared_enqueue = PreparedEnqueue {
                session: baka_id.clone(),
                command: QueueCommand {
                    id: FactId::new(),
                    at: UnixMillis(at_ms + 1),
                    expected_revision,
                    edit: QueueEdit::Enqueue {
                        request: Box::new(PreparedRequest {
                            id: comp_req_id.clone(),
                            message_id: comp_msg_id,
                            enqueue_memory_epoch: None,
                            source: comp_source_blob.reference().clone(),
                            resources: comp_resources_blob.reference().clone(),
                            required_tools: BTreeSet::new(),
                            spec: comp_spec,
                        }),
                        placement: QueuePlacement::Completion { caller: run },
                    },
                },
                contents: enqueue_blobs,
                followup: None,
            };
            fx.owner
                .store
                .data_writer()
                .expect("data writer")
                .write(prepared_enqueue)
                .await
                .expect("enqueue completion");

            let steering_rows = fx
                .owner
                .durable
                .queue()
                .steering(baka_id.clone(), run)
                .await
                .expect("steering query");
            assert_eq!(
                steering_rows.entries.len(),
                1,
                "{label}: completion must populate target_run in durable queue"
            );

            let context = ToolCallContext {
                execution: ExecutionIdentity {
                    session_id: baka_id.clone(),
                    turn_id,
                    run_id: run,
                },
                operation_id: format!("op-sleep-{label}"),
                call: ToolCallIdentity {
                    tool_call_id: format!("call-sleep-{label}"),
                    origin: ToolOrigin::External {
                        task: ExternalTaskId::new(),
                        operation: Uuid::new_v4(),
                        package_id: "maka.agent.agent".into(),
                        entry_id: "external".into(),
                        activation: "test-activation".into(),
                    },
                },
                custody: None,
            };
            let effect = fx
                .owner
                .baka
                .prepare(
                    SLEEP.into(),
                    serde_json::json!({}),
                    context,
                    CancellationToken::new(),
                )
                .await
                .expect("prepare sleep");
            let running = effect
                .begin(0, CancellationToken::new())
                .expect("begin sleep");
            let (_custody, execution) = running.execute();
            let outcome = execution.await;
            if expect_rejected {
                let Err(err) = outcome else {
                    panic!(
                        "{label}: steerable runtime must reject sleep while completion steering is pending"
                    );
                };
                assert!(
                    err.to_string().contains("A message is about to reach you"),
                    "{label}: unexpected rejection error: {err}"
                );
            } else {
                if let Err(err) = outcome {
                    panic!(
                        "{label}: interrupt-resume runtime must allow sleep instead of falsely promising mid-turn steering: {err}"
                    );
                }
                let pending = fx
                    .owner
                    .durable
                    .queue()
                    .entry(baka_id.clone(), comp_req_id)
                    .await
                    .expect("query completion entry");
                assert!(
                    pending.is_some(),
                    "{label}: completion must remain queued for followup after sleep"
                );
            }

            if acp_protocol.is_some() {
                external_owner.clear_active_acp_protocol(run);
            }
        }

        fx.shutdown().await;
    }
}
