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

//! Non-blocking inline choice prompts for MakaBot: validation, plain-text channel
//! fallback formatting, and atomic CAS resolution paired with user message dispatch.

use super::*;
use crate::contract::{
    BotChoiceMode, BotChoiceOption, BotChoicePrompt, BotChoiceResolution,
    BotChoiceResolutionUpdate, BotChoiceRespond, BotChoiceRespondResult, BotMessage, Send,
    SendDelivery, SendResult,
};
use crate::owner::send::{NativeMutation, PreparedAgentSend, PreparedSend};
use maka_agent_facts::input::QuoteRef;
use maka_agent_state::queue::QueueEdit;
use maka_event_log::{
    StoreError as RootError,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex, Weak as StdWeak};

pub(super) const MAX_CHOICE_ID_CHARS: usize = 24;
pub(super) const MAX_CHOICE_PROMPT_CHARS: usize = 400;
pub(super) const MIN_CHOICE_OPTIONS: usize = 2;
pub(super) const MAX_CHOICE_OPTIONS: usize = 8;
pub(super) const MAX_CHOICE_OPTION_ID_CHARS: usize = 48;
pub(super) const MAX_CHOICE_OPTION_LABEL_CHARS: usize = 120;
pub(super) const MAX_CHOICE_OPTION_DESCRIPTION_CHARS: usize = 240;
pub(super) const MAX_CHOICE_NOTE_CHARS: usize = 2_000;

/// Option item accepted by `SendUser` when attaching an inline choice card.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SendUserChoiceOptionInput {
    /// Stable option identifier within this choice card (unique, 1..=48 chars).
    #[schemars(length(min = 1, max = 48))]
    pub id: String,
    /// Concise option label shown to the user (1..=120 chars).
    #[schemars(length(min = 1, max = 120))]
    pub label: String,
    /// Optional secondary description clarifying this option (up to 240 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 240))]
    pub description: Option<String>,
}

/// Structured non-blocking decision prompt accepted by `SendUser`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SendUserChoiceInput {
    /// Optional short anchor id (`^[A-Za-z0-9_-]{1,24}$`). When omitted, the Host
    /// derives `D<sequence>` automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 24))]
    pub id: Option<String>,
    /// Question or decision title shown at the top of the card (1..=400 chars).
    #[schemars(length(min = 1, max = 400))]
    pub prompt: String,
    /// `"single"` (default) or `"multi"`.
    #[serde(default)]
    pub mode: BotChoiceMode,
    /// Between 2 and 8 distinct selectable options.
    #[schemars(length(min = 2, max = 8))]
    pub options: Vec<SendUserChoiceOptionInput>,
    /// When true, the user may add a free-text note or reply with a note alone.
    #[serde(default)]
    pub allow_other: bool,
}

/// Validated, normalized choice prompt before outbox sequence assignment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::owner) struct NormalizedChoiceInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub prompt: String,
    pub mode: BotChoiceMode,
    pub options: Vec<BotChoiceOption>,
    pub allow_other: bool,
}

impl NormalizedChoiceInput {
    pub(super) fn into_prompt(self, sequence: u64) -> BotChoicePrompt {
        let id = self.id.unwrap_or_else(|| format!("D{sequence}"));
        BotChoicePrompt {
            id,
            prompt: self.prompt,
            mode: self.mode,
            options: self.options,
            allow_other: self.allow_other,
            resolution: None,
        }
    }
}

fn is_valid_choice_id(id: &str) -> bool {
    let len = id.chars().count();
    (1..=MAX_CHOICE_ID_CHARS).contains(&len)
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Collapse embedded newlines, tabs, and repeated whitespace so single-line prompt/option
/// projections stay clean across IM plain-text fallback and structured user replies.
fn normalize_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn validate_and_normalize_choice(
    input: &SendUserChoiceInput,
) -> Result<NormalizedChoiceInput, String> {
    let id = match input.id.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(value) => {
            if !is_valid_choice_id(value) {
                return Err(format!(
                    "choices.id must match ^[A-Za-z0-9_-]{{1,{MAX_CHOICE_ID_CHARS}}}$"
                ));
            }
            Some(value.to_owned())
        }
    };

    let prompt = normalize_single_line(&input.prompt);
    if prompt.is_empty() {
        return Err("choices.prompt must not be empty".into());
    }
    if prompt.chars().count() > MAX_CHOICE_PROMPT_CHARS {
        return Err(format!(
            "choices.prompt must be at most {MAX_CHOICE_PROMPT_CHARS} characters"
        ));
    }

    if !(MIN_CHOICE_OPTIONS..=MAX_CHOICE_OPTIONS).contains(&input.options.len()) {
        return Err(format!(
            "choices.options must contain between {MIN_CHOICE_OPTIONS} and {MAX_CHOICE_OPTIONS} options"
        ));
    }

    let mut seen_ids = HashSet::with_capacity(input.options.len());
    let mut options = Vec::with_capacity(input.options.len());
    for (index, option) in input.options.iter().enumerate() {
        let opt_id = option.id.trim().to_owned();
        if opt_id.is_empty() {
            return Err(format!("choices.options[{index}].id must not be empty"));
        }
        if opt_id.chars().count() > MAX_CHOICE_OPTION_ID_CHARS {
            return Err(format!(
                "choices.options[{index}].id must be at most {MAX_CHOICE_OPTION_ID_CHARS} characters"
            ));
        }
        if !seen_ids.insert(opt_id.clone()) {
            return Err(format!("choices.options contains duplicate id '{opt_id}'"));
        }

        let label = normalize_single_line(&option.label);
        if label.is_empty() {
            return Err(format!("choices.options[{index}].label must not be empty"));
        }
        if label.chars().count() > MAX_CHOICE_OPTION_LABEL_CHARS {
            return Err(format!(
                "choices.options[{index}].label must be at most {MAX_CHOICE_OPTION_LABEL_CHARS} characters"
            ));
        }

        let description = match option.description.as_deref().map(normalize_single_line) {
            None => None,
            Some(desc) if desc.is_empty() => None,
            Some(desc) => {
                if desc.chars().count() > MAX_CHOICE_OPTION_DESCRIPTION_CHARS {
                    return Err(format!(
                        "choices.options[{index}].description must be at most {MAX_CHOICE_OPTION_DESCRIPTION_CHARS} characters"
                    ));
                }
                Some(desc)
            }
        };

        options.push(BotChoiceOption {
            id: opt_id,
            label,
            description,
        });
    }

    Ok(NormalizedChoiceInput {
        id,
        prompt,
        mode: input.mode,
        options,
        allow_other: input.allow_other,
    })
}

/// Pure plain-text fallback projection used by all IM channels and plain-text exports.
pub(in crate::owner) fn format_bot_choice_prompt_plain_text(prompt: &BotChoicePrompt) -> String {
    let mode_hint = match prompt.mode {
        BotChoiceMode::Single => "Single choice",
        BotChoiceMode::Multi => "Multiple choice",
    };
    let mut lines = Vec::with_capacity(prompt.options.len() + 2);
    lines.push(format!(
        "[Decision #{}] {} ({mode_hint})",
        prompt.id, prompt.prompt
    ));
    for (idx, option) in prompt.options.iter().enumerate() {
        let num = idx + 1;
        match option.description.as_deref().map(str::trim) {
            Some(desc) if !desc.is_empty() => {
                lines.push(format!("{num}. {} — {desc}", option.label));
            }
            _ => lines.push(format!("{num}. {}", option.label)),
        }
    }
    let reply_hint = match (prompt.mode, prompt.allow_other) {
        (BotChoiceMode::Single, false) => "Reply with the option number or label.",
        (BotChoiceMode::Single, true) => "Reply with the option number, label, or your own note.",
        (BotChoiceMode::Multi, false) => "Reply with one or more option numbers or labels.",
        (BotChoiceMode::Multi, true) => {
            "Reply with one or more option numbers, labels, or your own note."
        }
    };
    lines.push(reply_hint.to_owned());
    lines.join("\n")
}

/// Combine an outbox message's body text with its formatted inline choices (if any).
pub(in crate::owner) fn combine_bot_message_text_and_choices(
    text: &str,
    choices: Option<&BotChoicePrompt>,
) -> String {
    let trimmed = text.trim();
    let Some(prompt) = choices else {
        return text.to_owned();
    };
    let formatted = format_bot_choice_prompt_plain_text(prompt);
    if trimmed.is_empty() {
        formatted
    } else {
        format!("{trimmed}\n\n{formatted}")
    }
}

/// Structured user message delivered back into the Bot session when a choice card is submitted.
pub(super) fn format_bot_choice_user_message(
    prompt: &BotChoicePrompt,
    selected_labels: &[String],
    note: Option<&str>,
) -> String {
    let mut lines = vec![format!("[Decision #{}] {}", prompt.id, prompt.prompt)];
    if !selected_labels.is_empty() {
        lines.push(format!("Selected: {}", selected_labels.join(", ")));
    }
    if let Some(note) = note {
        lines.push(format!("Note: {note}"));
    }
    lines.join("\n")
}

/// Per-(session, sequence) weak mutex map serializing concurrent choice submissions
/// without retaining entries once in-flight calls finish.
#[derive(Default)]
pub(super) struct BotChoiceLocks {
    guards: StdMutex<HashMap<(String, u64), StdWeak<tokio::sync::Mutex<()>>>>,
}

impl BotChoiceLocks {
    pub(super) async fn lock(
        &self,
        session: &str,
        sequence: u64,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = {
            let mut map = self.guards.lock().expect("bot choice locks");
            map.retain(|_, weak| weak.strong_count() > 0);
            let key = (session.to_owned(), sequence);
            if let Some(existing) = map.get(&key).and_then(StdWeak::upgrade) {
                existing
            } else {
                let created = Arc::new(tokio::sync::Mutex::new(()));
                map.insert(key, Arc::downgrade(&created));
                created
            }
        };
        mutex.lock_owned().await
    }
}

struct ValidatedChoiceSelection {
    selected_option_ids: Vec<String>,
    selected_labels: Vec<String>,
    note: Option<String>,
}

fn validate_choice_response(
    prompt: &BotChoicePrompt,
    input: &BotChoiceRespond,
) -> Result<ValidatedChoiceSelection, String> {
    if prompt.id != input.choice_id.trim() {
        return Err("bot_choice_id_mismatch".into());
    }

    let mut seen = HashSet::new();
    let mut selected_option_ids = Vec::new();
    let mut selected_labels = Vec::new();
    for raw_id in &input.selected_option_ids {
        let id = raw_id.trim();
        if id.is_empty() {
            return Err("bot_choice_option_invalid".into());
        }
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let option = prompt
            .options
            .iter()
            .find(|opt| opt.id == id)
            .ok_or_else(|| "bot_choice_option_invalid".to_owned())?;
        selected_option_ids.push(option.id.clone());
        selected_labels.push(option.label.clone());
    }

    if matches!(prompt.mode, BotChoiceMode::Single) && selected_option_ids.len() > 1 {
        return Err("bot_choice_single_mode_violation".into());
    }

    let note = match input.note.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(value) => {
            if !prompt.allow_other {
                return Err("bot_choice_note_not_allowed".into());
            }
            if value.chars().count() > MAX_CHOICE_NOTE_CHARS {
                return Err("bot_choice_note_too_long".into());
            }
            Some(value.to_owned())
        }
    };

    if selected_option_ids.is_empty() && !(prompt.allow_other && note.is_some()) {
        return Err("bot_choice_selection_required".into());
    }

    Ok(ValidatedChoiceSelection {
        selected_option_ids,
        selected_labels,
        note,
    })
}

struct CommitBotChoiceValue {
    result: BotChoiceRespondResult,
    changed: Option<tokio::sync::watch::Sender<()>>,
}

impl Serialize for CommitBotChoiceValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.result.serialize(serializer)
    }
}

/// Atomically enqueues the user's decision message and CAS-updates the target outbox
/// message's `choices.resolution` + outbox head revision in a single SQLite transaction.
struct CommitBotChoice {
    bot: Arc<Bot>,
    writer: DataWriter,
    session: String,
    sequence: u64,
    choice_id: String,
    selected_option_ids: Vec<String>,
    selected_labels: Vec<String>,
    note: Option<String>,
    resolved_at: i64,
    message_id: String,
    send: Box<PreparedAgentSend>,
    guard: Arc<tokio::sync::OwnedMutexGuard<()>>,
}

impl CommitBotChoice {
    fn read_required<T: serde::de::DeserializeOwned>(
        &self,
        db: &Connection,
        key: &str,
        missing_err: &str,
    ) -> Result<(u64, T), RootError> {
        let entry = self
            .bot
            .storage
            .read_in_transaction(db, key, &self.writer)?
            .ok_or_else(|| RootError::InvalidTransition(missing_err.into()))?;
        let value = entry
            .data
            .value()
            .ok_or_else(|| RootError::InvalidTransition(missing_err.into()))?;
        Ok((entry.revision, serde_json::from_value(value.clone())?))
    }

    fn send_turn_id(&self) -> Option<String> {
        match &self.send.queue.command.edit {
            QueueEdit::Enqueue { request, .. } => Some(request.spec.turn_id.clone()),
            _ => None,
        }
    }
}

impl Statement for CommitBotChoice {
    type Value = CommitBotChoiceValue;
    type Output = ();

    fn allows_optimistic_batch(&self) -> bool {
        false
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = self.send.retain();
        retained.push(self.guard.clone());
        retained
    }

    fn execute(&self, db: &Connection) -> Result<Prepared<Self::Value>, RootError> {
        let msg_key = message_key(&self.session, self.sequence);
        let (msg_revision, mut message): (u64, BotMessage) =
            self.read_required(db, &msg_key, "bot_choice_not_found")?;
        let Some(choices) = message.choices.as_mut() else {
            return Err(RootError::InvalidTransition("bot_choice_not_found".into()));
        };
        if choices.id != self.choice_id {
            return Err(RootError::InvalidTransition(
                "bot_choice_id_mismatch".into(),
            ));
        }
        if let Some(existing) = choices.resolution.clone() {
            return Ok(Prepared {
                value: CommitBotChoiceValue {
                    result: BotChoiceRespondResult::AlreadyResolved {
                        sequence: self.sequence,
                        choice_id: choices.id.clone(),
                        resolution: existing,
                    },
                    changed: None,
                },
                changed: false,
                notification: Notification::NONE,
            });
        }

        // Execute the user send inside the same transaction first: if send fails
        // (e.g. workspace rebind / queue conflict), the transaction rolls back and
        // the choice card stays unresolved for retry.
        let queued = self.send.execute(db)?;

        let resolution = BotChoiceResolution {
            selected_option_ids: self.selected_option_ids.clone(),
            selected_labels: self.selected_labels.clone(),
            note: self.note.clone(),
            resolved_at: self.resolved_at,
            turn_id: self.send_turn_id(),
        };
        choices.resolution = Some(resolution.clone());
        let source_turn_id = message.turn_id.clone();

        let head_k = head_key(&self.session);
        let (head_revision, mut head): (u64, Head) =
            self.read_required(db, &head_k, "bot_outbox_head_missing")?;
        let next_revision = head
            .choice_resolution
            .as_ref()
            .map_or(1, |prev| prev.revision + 1);
        head.choice_resolution = Some(BotChoiceResolutionUpdate {
            revision: next_revision,
            sequence: self.sequence,
            turn_id: source_turn_id,
            choice_id: self.choice_id.clone(),
            resolution: resolution.clone(),
        });

        let writes = vec![
            Mutation {
                key: msg_key,
                expected_revision: Some(msg_revision),
                data: Data::Present(serde_json::to_value(&message)?),
            },
            Mutation {
                key: head_k,
                expected_revision: Some(head_revision),
                data: Data::Present(serde_json::to_value(&head)?),
            },
        ];
        let outbox = self
            .bot
            .storage
            .prepare_statement(writes, &self.writer)?
            .execute(db)?;

        Ok(Prepared {
            value: CommitBotChoiceValue {
                result: BotChoiceRespondResult::Resolved {
                    sequence: self.sequence,
                    choice_id: self.choice_id.clone(),
                    resolution,
                    message_id: self.message_id.clone(),
                },
                changed: Some(self.bot.changed.clone()),
            },
            changed: queued.changed || outbox.changed,
            notification: queued.notification.combine(outbox.notification),
        })
    }

    fn committed(value: Self::Value) {
        if let Some(tx) = value.changed {
            tx.send_replace(());
        }
    }

    fn isolated_rejection(error: &RootError) -> bool {
        PreparedAgentSend::isolated_rejection(error)
            || matches!(
                error.underlying(),
                RootError::InvalidTransition(_) | RootError::RevisionConflict { .. }
            )
    }
}

impl Owner {
    /// Atomically resolve a Bot inline choice card and enqueue the corresponding
    /// user decision message into the Bot session.
    pub async fn respond_bot_choice(
        self: &Arc<Self>,
        input: BotChoiceRespond,
        operation: &maka_plugin_core::operation::RecoveryRef,
        parent: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<BotChoiceRespondResult>, String> {
        if !self.settings.bot {
            return Err("bot_session_unavailable".into());
        }
        self.bot.load().await.map_err(|error| error.to_string())?;
        if !self.owns(&input.session_id) || !self.bot.is(&input.session_id) {
            return Err("bot_session_unavailable".into());
        }

        let guard = Arc::new(
            self.bot
                .choice_locks
                .lock(&input.session_id, input.sequence)
                .await,
        );

        let message = self
            .bot
            .outbox_message(&input.session_id, input.sequence)
            .await?
            .ok_or_else(|| "bot_choice_not_found".to_owned())?;
        let prompt = message
            .choices
            .as_ref()
            .ok_or_else(|| "bot_choice_not_found".to_owned())?;

        if prompt.id != input.choice_id.trim() {
            return Err("bot_choice_id_mismatch".into());
        }

        if let Some(existing) = prompt.resolution.clone() {
            return Ok(NativeMutation::Returned(
                BotChoiceRespondResult::AlreadyResolved {
                    sequence: input.sequence,
                    choice_id: prompt.id.clone(),
                    resolution: existing,
                },
            ));
        }

        let validated = validate_choice_response(prompt, &input)?;
        let message_text = format_bot_choice_user_message(
            prompt,
            &validated.selected_labels,
            validated.note.as_deref(),
        );
        let quote_text: String = prompt.prompt.chars().take(240).collect();
        let quote = QuoteRef {
            source_message_id: Some(format!("bot/{}", message.sequence)),
            text: quote_text,
            label: Some("Maka".to_owned()),
            source_turn_id: message.turn_id.clone(),
            source: None,
            note: None,
        };

        let send_input = Send {
            session_id: input.session_id.clone(),
            message: message_text,
            quotes: vec![quote],
            stage_context: None,
            backend: None,
            attachments: Vec::new(),
            delivery: Some(SendDelivery::Steer),
            expected_run_id: None,
            on_complete: None,
            mentions: Vec::new(),
            reply_to: None,
        };

        let send_key = self.send_key(operation, &input.session_id);
        match self
            .prepare_user_send(send_input, &send_key, operation, parent)
            .await?
        {
            PreparedSend::Returned(SendResult::Rejected { reason, .. }) => {
                Ok(NativeMutation::Returned(BotChoiceRespondResult::Rejected {
                    reason,
                }))
            }
            PreparedSend::Returned(_) => Err("bot_choice_send_unexpected".into()),
            PreparedSend::Ready { value, statement } => {
                let resolved_at = i64::try_from(now()).map_err(|_| "agent_clock_invalid")?;
                let bot = self.bot.clone();
                let session = input.session_id;
                let sequence = input.sequence;
                let choice_id = prompt.id.clone();
                let message_id = value.message_id;
                let change = self
                    .message_writer(parent)?
                    .prepare_result(move |writer| {
                        Ok(CommitBotChoice {
                            bot,
                            writer,
                            session,
                            sequence,
                            choice_id,
                            selected_option_ids: validated.selected_option_ids,
                            selected_labels: validated.selected_labels,
                            note: validated.note,
                            resolved_at,
                            message_id,
                            send: statement,
                            guard,
                        })
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_choice_input() -> SendUserChoiceInput {
        SendUserChoiceInput {
            id: None,
            prompt: "Deploy to production?".into(),
            mode: BotChoiceMode::Single,
            options: vec![
                SendUserChoiceOptionInput {
                    id: "staging".into(),
                    label: "Staging first".into(),
                    description: Some("Verify migration on staging".into()),
                },
                SendUserChoiceOptionInput {
                    id: "prod".into(),
                    label: "Direct to production".into(),
                    description: None,
                },
            ],
            allow_other: true,
        }
    }

    #[test]
    fn choice_input_validation_enforces_bounds_and_uniqueness() {
        let normalized = validate_and_normalize_choice(&sample_choice_input()).expect("valid");
        let prompt = normalized.into_prompt(12);
        assert_eq!(prompt.id, "D12");
        assert_eq!(prompt.options.len(), 2);

        let mut custom_id = sample_choice_input();
        custom_id.id = Some("deploy_01".into());
        assert_eq!(
            validate_and_normalize_choice(&custom_id)
                .expect("valid id")
                .into_prompt(99)
                .id,
            "deploy_01"
        );

        let mut bad_id = sample_choice_input();
        bad_id.id = Some("bad id!".into());
        assert!(validate_and_normalize_choice(&bad_id).is_err());

        let mut empty_prompt = sample_choice_input();
        empty_prompt.prompt = "   ".into();
        assert!(validate_and_normalize_choice(&empty_prompt).is_err());

        let mut long_prompt = sample_choice_input();
        long_prompt.prompt = "a".repeat(MAX_CHOICE_PROMPT_CHARS + 1);
        assert!(validate_and_normalize_choice(&long_prompt).is_err());

        let mut too_few = sample_choice_input();
        too_few.options.truncate(1);
        assert!(validate_and_normalize_choice(&too_few).is_err());

        let mut too_many = sample_choice_input();
        too_many.options = (0..9)
            .map(|i| SendUserChoiceOptionInput {
                id: format!("o{i}"),
                label: format!("Option {i}"),
                description: None,
            })
            .collect();
        assert!(validate_and_normalize_choice(&too_many).is_err());

        let mut duplicate = sample_choice_input();
        duplicate.options[1].id = "staging".into();
        assert!(validate_and_normalize_choice(&duplicate).is_err());

        // Embedded newlines and extra whitespace are collapsed into clean single lines
        let mut multiline = sample_choice_input();
        multiline.prompt = "Deploy\n  to\r\nproduction?".into();
        multiline.options[0].label = "Staging\nfirst".into();
        multiline.options[0].description = Some("Verify\r\nmigration\tfirst".into());
        let normalized_ml = validate_and_normalize_choice(&multiline)
            .expect("multiline collapsed")
            .into_prompt(3);
        assert_eq!(normalized_ml.prompt, "Deploy to production?");
        assert_eq!(normalized_ml.options[0].label, "Staging first");
        assert_eq!(
            normalized_ml.options[0].description.as_deref(),
            Some("Verify migration first")
        );
        let rendered = format_bot_choice_prompt_plain_text(&normalized_ml);
        assert_eq!(rendered.lines().count(), 4, "{rendered}");
    }

    #[test]
    fn choice_response_validation_rejects_invalid_options_and_enforces_mode() {
        let single_prompt = validate_and_normalize_choice(&sample_choice_input())
            .unwrap()
            .into_prompt(4);
        let mk_req = |ids: &[&str], note: Option<&str>| BotChoiceRespond {
            session_id: "bot".into(),
            sequence: 4,
            choice_id: "D4".into(),
            selected_option_ids: ids.iter().map(|s| (*s).to_owned()).collect(),
            note: note.map(str::to_owned),
        };

        // Unknown option rejected
        assert_eq!(
            validate_choice_response(&single_prompt, &mk_req(&["missing"], None))
                .err()
                .as_deref(),
            Some("bot_choice_option_invalid")
        );
        // Single mode rejects >1 distinct selections
        assert_eq!(
            validate_choice_response(&single_prompt, &mk_req(&["staging", "prod"], None))
                .err()
                .as_deref(),
            Some("bot_choice_single_mode_violation")
        );
        // Duplicate same option id is deduplicated in single mode
        let dedup =
            validate_choice_response(&single_prompt, &mk_req(&["staging", "staging"], None))
                .expect("dedup ok");
        assert_eq!(dedup.selected_option_ids, vec!["staging"]);
        // Empty selection allowed when allow_other=true and note is non-empty
        let note_only =
            validate_choice_response(&single_prompt, &mk_req(&[], Some("  Wait until Friday  ")))
                .expect("note only ok");
        assert!(note_only.selected_option_ids.is_empty());
        assert_eq!(note_only.note.as_deref(), Some("Wait until Friday"));
        // Empty selection + empty note rejected
        assert_eq!(
            validate_choice_response(&single_prompt, &mk_req(&[], Some("   ")))
                .err()
                .as_deref(),
            Some("bot_choice_selection_required")
        );

        // Multi mode with allow_other=false rejects note and allows multiple options
        let mut multi_in = sample_choice_input();
        multi_in.mode = BotChoiceMode::Multi;
        multi_in.allow_other = false;
        let multi_prompt = validate_and_normalize_choice(&multi_in)
            .unwrap()
            .into_prompt(4);
        let multi_ok = validate_choice_response(&multi_prompt, &mk_req(&["staging", "prod"], None))
            .expect("multi ok");
        assert_eq!(multi_ok.selected_option_ids, vec!["staging", "prod"]);
        assert_eq!(
            validate_choice_response(&multi_prompt, &mk_req(&["staging"], Some("extra")))
                .err()
                .as_deref(),
            Some("bot_choice_note_not_allowed")
        );
    }

    #[test]
    fn plain_text_fallback_formats_single_multi_and_descriptions() {
        let single = validate_and_normalize_choice(&sample_choice_input())
            .unwrap()
            .into_prompt(12);
        let rendered = format_bot_choice_prompt_plain_text(&single);
        assert!(rendered.contains("[Decision #D12] Deploy to production? (Single choice)"));
        assert!(rendered.contains("1. Staging first — Verify migration on staging"));
        assert!(rendered.contains("2. Direct to production"));
        assert!(rendered.contains("option number, label, or your own note"));

        let combined =
            combine_bot_message_text_and_choices("Release summary ready.", Some(&single));
        assert!(combined.starts_with("Release summary ready.\n\n[Decision #D12]"));

        let choice_only = combine_bot_message_text_and_choices("   ", Some(&single));
        assert!(choice_only.starts_with("[Decision #D12]"));
    }

    #[test]
    fn bot_message_backward_compat_deserialization_and_preview_fallback() {
        // Historical outbox records without `choices` deserialize cleanly.
        let legacy = serde_json::json!({
            "sequence": 1,
            "messageId": "m-legacy",
            "index": 0,
            "text": "Hello from before choices",
            "at": 1700000000000i64
        });
        let parsed: BotMessage = serde_json::from_value(legacy).expect("legacy BotMessage");
        assert!(parsed.choices.is_none());
        assert_eq!(preview_message(&parsed), "Hello from before choices");

        // Choice-only message falls back to `choices.prompt` in preview_message().
        let prompt = validate_and_normalize_choice(&sample_choice_input())
            .unwrap()
            .into_prompt(7);
        let choice_only = BotMessage {
            discovery: None,
            sequence: 7,
            message_id: "m-choice".into(),
            index: 0,
            text: "   ".into(),
            attachments: Vec::new(),
            choices: Some(prompt),
            at: 1700000000001,
            turn_id: Some("turn-1".into()),
        };
        assert_eq!(preview_message(&choice_only), "Deploy to production?");
    }
}
