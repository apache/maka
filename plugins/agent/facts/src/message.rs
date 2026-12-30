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

//! Durable message provenance shared by admission, execution and recovery.
use crate::input::{DeliveredMessage, MessageInput};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WithdrawalResult {
    Delivered,
    Cancelled,
}

/// User turns since the last worker observation. A single publication can
/// cover several runs, and a run can consume several user messages.
#[derive(Default, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorkUserProgress {
    pub turns: u64,
    #[schemars(length(max = 160))]
    pub preview: String,
}

impl WorkUserProgress {
    pub fn append(&mut self, text: &str, turns: u64) {
        const LIMIT: usize = 160;
        self.turns = self.turns.saturating_add(turns);
        if !self.preview.is_empty() {
            self.preview.push('\n');
        }
        self.preview.extend(text.chars().take(LIMIT));
        if let Some((index, ch)) = self.preview.char_indices().rev().nth(LIMIT) {
            self.preview.drain(..index + ch.len_utf8());
        }
    }
}

/// Trusted producer attribution, preserved independently of editable content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum MessageOrigin {
    SessionCompletion {
        session_id: String,
        message_id: String,
    },
    Session {
        execution: crate::durable::ExecutionIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hop_count: Option<u8>,
    },
    CrossRoot {
        root_id: String,
        session_id: Option<String>,
        hop_count: u8,
    },
    Room {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        root_id: Option<String>,
        session_id: String,
        message_id: String,
        author: crate::room::RoomAuthor,
        reply_to: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mentions: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hop_count: Option<u8>,
    },
    RoomSpace {
        room_id: String,
        space_id: String,
        seat_id: String,
    },
    Automation {
        automation_id: String,
        title: String,
    },
    Goal {
        goal_id: String,
        objective: String,
    },
    /// A worker conversation created by Baka finished a run or needs attention.
    BakaWorker {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<crate::durable::RunId>,
    },
    WorkFactsDelta {},
    /// A scheduled investigation submitted findings for Baka to review.
    DiscoveryReport {
        session_id: String,
    },
    Discovery {
        task_id: String,
        title: String,
    },
}
pub fn worker_wake_identity(worker: &str, run: crate::durable::RunId) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(format!("baka-worker/{worker}/{run}")))[..32].to_owned()
}

pub fn finished_run_identity(worker: &str, run: crate::durable::RunId) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(format!("session-completion/{worker}/{run}")))[..32].to_owned()
}

impl MessageOrigin {
    pub fn prompt_header(&self, language: crate::language::Language) -> String {
        use crate::room::RoomAuthor;
        let mut header = format!(
            "{}{}]\n",
            Self::prompt_header_prefix(language),
            serde_json::to_string(self).expect("message origin is serializable")
        );
        match self {
            Self::Room {
                root_id,
                session_id,
                message_id,
                author,
                ..
            } => {
                let sender = match author {
                    RoomAuthor::Human => {
                        crate::i18n::session::origin_room_human_mention(language).to_owned()
                    }
                    RoomAuthor::RemoteHuman { .. }
                    | RoomAuthor::GuestHuman { .. }
                    | RoomAuthor::GuestAgent { .. } => format!("{author} mentioned you in a Room."),
                    RoomAuthor::Scheduled => {
                        "A scheduled message mentioned you in a Room.".to_owned()
                    }
                    RoomAuthor::Session { execution } => {
                        crate::i18n::session::origin_room_session_mention(
                            language,
                            &execution.session_id,
                        )
                    }
                    RoomAuthor::Remote {
                        root_id,
                        session_id,
                    } => crate::i18n::session::origin_room_session_mention(
                        language,
                        &format!("{root_id}/{session_id}"),
                    ),
                };
                if let Some(root_id) = root_id {
                    let room = format!("maka://root/{root_id}/session/{session_id}");
                    let read = serde_json::json!({ "path": room });
                    let reply = serde_json::json!({ "sessionId": room, "replyTo": message_id });
                    header.push_str(&sender);
                    header.push_str(&format!("\nRead Room context with Read({read}). Reply with SessionSend({reply}) and a message.\n"));
                    return header;
                }
                let read_room =
                    serde_json::json!({"path": format!("maka://session/{session_id}")}).to_string();
                let session_read = serde_json::json!({
                    "sessionId": session_id,
                    "messageId": message_id,
                    "anchor": "before",
                })
                .to_string();
                let reply =
                    serde_json::json!({"sessionId": session_id, "replyTo": message_id}).to_string();
                let instruction = crate::i18n::session::origin_room_instruction(
                    language,
                    &read_room,
                    &reply,
                    &session_read,
                );
                header.push_str(&sender);
                header.push('\n');
                header.push_str(&instruction);
            }
            Self::Session { execution, .. } => {
                header.push_str(&crate::i18n::session::origin_session_guidance(
                    language,
                    &execution.session_id,
                ));
            }
            Self::Automation { title, .. } => {
                let quoted = format!("{title:?}");
                header.push_str(&crate::i18n::session::origin_automation_guidance(
                    language, &quoted,
                ));
            }
            Self::Goal { objective, .. } => {
                let quoted = format!("{objective:?}");
                header.push_str(&crate::i18n::session::origin_goal_guidance(
                    language, &quoted,
                ));
            }
            Self::SessionCompletion { .. }
            | Self::RoomSpace { .. }
            | Self::CrossRoot { .. }
            | Self::BakaWorker { .. }
            | Self::WorkFactsDelta {}
            | Self::DiscoveryReport { .. }
            | Self::Discovery { .. } => {}
        }
        header
    }

    pub fn prompt_header_prefix(language: crate::language::Language) -> &'static str {
        crate::i18n::session::message_source_prefix(language)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::SessionCompletion {
                session_id,
                message_id,
            } => {
                crate::interaction::entity_id(session_id)?;
                crate::interaction::entity_id(message_id)
            }
            Self::Session { execution, .. } => {
                crate::interaction::entity_id(&execution.session_id)?;
                crate::interaction::entity_id(&execution.turn_id)?;
                Ok(())
            }
            Self::CrossRoot {
                root_id,
                session_id,
                ..
            } => {
                crate::interaction::entity_id(root_id)?;
                if let Some(session_id) = session_id {
                    crate::interaction::entity_id(session_id)?;
                }
                Ok(())
            }
            Self::Room {
                root_id,
                session_id,
                message_id,
                author,
                reply_to,
                mentions,
                hop_count: _,
            } => {
                crate::interaction::entity_id(session_id)?;
                crate::interaction::entity_id(message_id)?;
                if let Some(root) = root_id {
                    crate::interaction::entity_id(root)?;
                }
                use crate::room::RoomAuthor;
                match author {
                    RoomAuthor::Human => {}
                    RoomAuthor::RemoteHuman { root_id } => crate::interaction::entity_id(root_id)?,
                    RoomAuthor::Remote {
                        root_id,
                        session_id,
                    } => {
                        crate::interaction::entity_id(root_id)?;
                        crate::interaction::entity_id(session_id)?;
                    }
                    RoomAuthor::Session { execution } => {
                        crate::interaction::entity_id(&execution.session_id)?;
                        crate::interaction::entity_id(&execution.turn_id)?;
                    }
                    RoomAuthor::GuestHuman { membership_id, .. }
                    | RoomAuthor::GuestAgent { membership_id, .. } => {
                        crate::interaction::entity_id(membership_id)?
                    }
                    RoomAuthor::Scheduled => {}
                }
                if let Some(message) = reply_to {
                    crate::interaction::entity_id(message)?;
                }
                for mention in mentions {
                    crate::interaction::entity_id(mention)?;
                }
                Ok(())
            }
            Self::RoomSpace {
                room_id,
                space_id,
                seat_id,
            } => {
                if room_id.trim().is_empty()
                    || space_id.trim().is_empty()
                    || seat_id.trim().is_empty()
                {
                    return Err("Room Space wake requires a room, space and seat");
                }
                Ok(())
            }
            Self::Goal { goal_id, objective } => {
                crate::interaction::entity_id(goal_id)?;
                if objective.trim().is_empty() {
                    return Err("Goal objective is empty");
                }
                Ok(())
            }
            Self::Automation {
                automation_id,
                title,
            } => {
                crate::interaction::entity_id(automation_id)?;
                if title.trim().is_empty() {
                    return Err("Automation title is empty");
                }
                Ok(())
            }
            Self::Discovery { task_id, title } => {
                crate::interaction::entity_id(task_id)?;
                if title.trim().is_empty() {
                    return Err("Discovery title is empty");
                }
                Ok(())
            }
            Self::BakaWorker { session_id, .. } => {
                let Some(path) = session_id.strip_prefix("maka://root/") else {
                    return crate::interaction::entity_id(session_id);
                };
                let (root, worker) = path
                    .split_once("/session/")
                    .ok_or("Invalid worker Session URI")?;
                crate::interaction::entity_id(root)?;
                crate::interaction::entity_id(worker)
            }
            Self::DiscoveryReport { session_id } => crate::interaction::entity_id(session_id),
            Self::WorkFactsDelta {} => Ok(()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    CurrentTurn,
    NextTurn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmittedTurnIntent {
    pub input_selections: crate::input::Selections,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_selection_sources: crate::input::SelectionSources,
}
impl SubmittedTurnIntent {
    /// Source shape is not admission: Host verifies actual providers before use.
    pub fn is_exact_turn(&self) -> bool {
        crate::input::has_unbound_selections(&self.input_selections, &self.input_selection_sources)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        crate::input::validate_selection_sources(
            &self.input_selections,
            &self.input_selection_sources,
        )?;
        if self.input_selections.is_empty() {
            return Err("invalid submitted Turn intent");
        }
        Ok(())
    }
}

/// Current delivery disposition; promotion may change it to Steering while
/// submitted_placement preserves the original requested placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDisposition {
    TurnStarted,
    Steering,
    Followup,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootSourceMessage {
    #[serde(flatten)]
    pub message: DeliveredMessage,
    /// Input before plugin preparation, including the last accepted queue edit.
    /// Unlike the original submission digest, this follows edits to delivery.
    pub unprepared_content: MessageInput,
    pub submitted_placement: Placement,
    pub disposition: MessageDisposition,
    pub submitted_intent: Option<SubmittedTurnIntent>,
    /// Admitted from an external messaging channel inbox.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_channel: bool,
}

/// A Session-owned editing view, not proof that the Session admitted this message.
/// Reusing its content requires a fresh message identity and current preparation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditableMessage {
    pub message_id: String,
    pub turn_id: String,
    pub content: MessageInput,
    pub intent: Option<SubmittedTurnIntent>,
}

impl RootSourceMessage {
    /// Host-only provenance is not part of the visible text used by inline offsets.
    pub fn into_attributed_input(self, language: crate::language::Language) -> MessageInput {
        let DeliveredMessage {
            mut content,
            origin,
            ..
        } = self.message;
        if let Some(origin) = origin {
            content
                .display_text
                .get_or_insert_with(|| content.text.clone());
            content.text.insert_str(0, &origin.prompt_header(language));
        }
        content
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        self.message.validate()?;
        if !self.unprepared_content.preparation.is_empty() {
            return Err("invalid unprepared source content");
        }
        if let Some(intent) = &self.submitted_intent {
            intent.validate()?;
            if intent.is_exact_turn() && self.submitted_placement != Placement::CurrentTurn {
                return Err("exact Turn intent requires current_turn");
            }
        }
        Ok(())
    }
}

/// The canonical opening must consume exactly its ordered source batch.
pub fn validate_sources(
    content: &MessageInput,
    sources: &[RootSourceMessage],
) -> Result<(), &'static str> {
    crate::input::validate_receipts(&content.preparation)?;
    if sources.is_empty() {
        return Ok(());
    }
    let mut ids = HashSet::new();
    let started = sources[0].disposition == MessageDisposition::TurnStarted;
    for source in sources {
        source.validate()?;
        if !ids.insert(&source.message.message_id)
            || (sources.len() != 1
                && if started {
                    source.disposition != MessageDisposition::TurnStarted
                        || source.submitted_placement != Placement::CurrentTurn
                } else {
                    source.disposition == MessageDisposition::TurnStarted
                        || source
                            .submitted_intent
                            .as_ref()
                            .is_some_and(SubmittedTurnIntent::is_exact_turn)
                })
        {
            return Err("conflicting root message sources");
        }
    }
    if aggregate(sources.iter().map(|s| &s.message.content)) != *content {
        return Err("root content differs from its source messages");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ThinkingLevelState {
    #[default]
    Empty,
    All(crate::execution::ThinkingLevel),
    Incomplete,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThinkingLevelBatch(ThinkingLevelState);

impl ThinkingLevelBatch {
    pub fn push(&mut self, level: Option<crate::execution::ThinkingLevel>) {
        self.0 = match (self.0, level) {
            (ThinkingLevelState::Incomplete, _) | (_, None) => ThinkingLevelState::Incomplete,
            (ThinkingLevelState::Empty, Some(level)) => ThinkingLevelState::All(level),
            (ThinkingLevelState::All(prev), Some(level)) => {
                ThinkingLevelState::All(prev.max(level))
            }
        };
    }

    pub fn finish(self) -> Option<crate::execution::ThinkingLevel> {
        match self.0 {
            ThinkingLevelState::All(level) => Some(level),
            ThinkingLevelState::Empty | ThinkingLevelState::Incomplete => None,
        }
    }
}

/// Matches the client-source aggregate, including UTF-16 inline reference offsets.
pub fn aggregate<'a>(contents: impl IntoIterator<Item = &'a MessageInput>) -> MessageInput {
    let mut result = MessageInput::from("");
    let mut display = String::new();
    let mut offset = 0u64;
    let mut thinking_levels = ThinkingLevelBatch::default();
    for (index, content) in contents.into_iter().enumerate() {
        if index > 0 {
            result.text.push_str("\n\n");
            display.push_str("\n\n");
        }
        result.text.push_str(&content.text);
        result
            .preparation
            .extend(content.preparation.iter().cloned());
        let visible = content.display_text.as_deref().unwrap_or(&content.text);
        display.push_str(visible);
        append(&mut result.attachments, content.attachments.as_deref());
        append(&mut result.quotes, content.quotes.as_deref());
        append(
            &mut result.directory_references,
            content.directory_references.as_deref(),
        );
        if let Some(references) = &content.inline_references {
            let target = result.inline_references.get_or_insert_with(Vec::new);
            for reference in references {
                let mut reference = reference.clone();
                reference.start = reference.start.saturating_add(offset);
                target.push(reference);
            }
        }
        if content.stage_context.is_some() {
            result.stage_context = content.stage_context.clone();
        }
        thinking_levels.push(
            content
                .turn_recommendations
                .as_ref()
                .and_then(|rec| rec.thinking_level),
        );
        if let Some(recommendations) = &content.turn_recommendations
            && recommendations.has_prompt_recommendations()
        {
            let target = result
                .turn_recommendations
                .get_or_insert_with(Default::default);
            for tool in &recommendations.tools {
                if !target
                    .tools
                    .iter()
                    .any(|existing| existing.name == tool.name)
                {
                    target.tools.push(tool.clone());
                }
            }
            for skill in &recommendations.skills {
                if !target
                    .skills
                    .iter()
                    .any(|existing| existing.reference == skill.reference)
                {
                    target.skills.push(skill.clone());
                }
            }
            if target.skill_load_tool_declaration.is_none()
                && let Some(decl) = &recommendations.skill_load_tool_declaration
            {
                target.skill_load_tool_declaration = Some(decl.clone());
            }
        }
        offset = offset.saturating_add(visible.encode_utf16().count() as u64 + 2);
    }
    if let Some(level) = thinking_levels.finish() {
        result
            .turn_recommendations
            .get_or_insert_with(Default::default)
            .thinking_level = Some(level);
    }
    if display != result.text {
        result.display_text = Some(display);
    }
    result
}
fn append<T: Clone>(target: &mut Option<Vec<T>>, source: Option<&[T]>) {
    if let Some(source) = source.filter(|items| !items.is_empty()) {
        target
            .get_or_insert_with(Vec::new)
            .extend_from_slice(source);
    }
}

#[test]
fn only_baka_worker_accepts_a_qualified_session_identity() {
    let worker = |id: &str| MessageOrigin::BakaWorker {
        session_id: id.into(),
        run_id: None,
    };
    let uri = "maka://root/peer_1/session/task-2";
    assert_eq!(worker("task-2").validate(), Ok(()));
    assert_eq!(worker(uri).validate(), Ok(()));
    for invalid in [
        "maka://session/task-2",
        "maka://root//session/task-2",
        "maka://root/peer_1/session/",
        "maka://root/peer_1/session/task-2/",
        "maka://root/peer_1/session/task-2?through=3",
        "maka://root/peer_1/session/task-2/attachments/file",
    ] {
        assert!(worker(invalid).validate().is_err(), "{invalid}");
    }
    let report = MessageOrigin::DiscoveryReport {
        session_id: uri.into(),
    };
    assert!(report.validate().is_err());
}

#[cfg(test)]
mod discovery_tests {
    use super::MessageOrigin;
    use crate::language::Language;
    use serde_json::json;

    #[test]
    fn discovery_round_trips_as_a_single_localized_source_line() {
        let origin = MessageOrigin::Discovery {
            task_id: "task_1-a".into(),
            title: "Check \"releases\"\n每日".into(),
        };
        let wire = json!({
            "kind": "discovery", "taskId": "task_1-a", "title": "Check \"releases\"\n每日"
        });
        assert_eq!(origin.validate(), Ok(()));
        assert_eq!(serde_json::to_value(&origin).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<MessageOrigin>(wire).unwrap(),
            origin
        );

        for language in Language::all() {
            let header = origin.prompt_header(language);
            let (line, body) = header.split_once('\n').unwrap();
            assert_eq!(body, "");
            let metadata = line
                .strip_prefix(crate::i18n::session::message_source_prefix(language))
                .unwrap()
                .strip_suffix(']')
                .unwrap();
            assert_eq!(
                serde_json::from_str::<MessageOrigin>(metadata).unwrap(),
                origin
            );
        }
    }

    #[test]
    fn discovery_requires_a_valid_task_id_and_nonblank_title() {
        for (task_id, title) in [("", "Check"), ("task/1", "Check"), ("task_1", " \t\n")] {
            let origin = MessageOrigin::Discovery {
                task_id: task_id.into(),
                title: title.into(),
            };
            assert!(origin.validate().is_err(), "{origin:?}");
        }
    }
}

#[cfg(test)]
mod turn_recommendations_tests {
    use super::*;
    use crate::input::{
        RecommendedSkill, RecommendedTool, TurnRecommendations, render_turn_recommendations,
    };

    #[test]
    fn legacy_message_input_deserializes_and_aggregate_deduplicates_recommendations() {
        let legacy: MessageInput =
            serde_json::from_value(serde_json::json!({ "text": "hello", "display_text": null }))
                .expect("legacy MessageInput without turn_recommendations");
        assert!(legacy.turn_recommendations.is_none());

        let mut first = MessageInput::from("first");
        first.turn_recommendations = Some(TurnRecommendations {
            tools: vec![RecommendedTool {
                name: "NoteRead".into(),
                declaration: "NoteRead(input: { id: string }): Promise<unknown>;".into(),
            }],
            skills: vec![RecommendedSkill {
                reference: "user:agents:review".into(),
                name: "deep-code-review".into(),
                description: "Code review".into(),
                revision: "sha256:abc".into(),
                load_tool: Some("Skill".into()),
            }],
            skill_load_tool_declaration: None,
            thinking_level: Some(crate::execution::ThinkingLevel::Low),
        });
        let mut second = MessageInput::from("second");
        second.turn_recommendations = Some(TurnRecommendations {
            tools: vec![
                RecommendedTool {
                    name: "NoteRead".into(),
                    declaration: "NoteRead(input: { id: string }): Promise<unknown>;".into(),
                },
                RecommendedTool {
                    name: "WebFetch".into(),
                    declaration: "WebFetch(input: { url: string }): Promise<unknown>;".into(),
                },
            ],
            skills: vec![RecommendedSkill {
                reference: "user:agents:review".into(),
                name: "deep-code-review".into(),
                description: "Code review".into(),
                revision: "sha256:abc".into(),
                load_tool: Some("Skill".into()),
            }],
            skill_load_tool_declaration: None,
            thinking_level: Some(crate::execution::ThinkingLevel::High),
        });

        let merged = aggregate([&first, &second]);
        let rec = merged
            .turn_recommendations
            .as_ref()
            .expect("merged recommendations");
        let tool_names: Vec<_> = rec.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(tool_names, vec!["NoteRead", "WebFetch"]);
        assert_eq!(rec.skills.len(), 1);
        assert_eq!(
            rec.thinking_level,
            Some(crate::execution::ThinkingLevel::High)
        );

        let unrouted = MessageInput::from("third");
        let mixed = aggregate([&first, &unrouted]);
        assert_eq!(
            mixed
                .turn_recommendations
                .as_ref()
                .and_then(|rec| rec.thinking_level),
            None,
            "mixing a routed message with an unrouted message must fail open to None"
        );

        let effort_only = TurnRecommendations {
            thinking_level: Some(crate::execution::ThinkingLevel::Low),
            ..TurnRecommendations::default()
        };
        assert!(!effort_only.is_empty());
        assert!(!effort_only.has_prompt_recommendations());
        assert!(render_turn_recommendations(&effort_only).is_none());

        let rendered = render_turn_recommendations(rec).expect("rendered block");
        assert!(rendered.contains("<recommended_tools>"));
        assert!(rendered.contains("NoteRead(input:"));
        assert!(rendered.contains("<recommended_skills>"));
        assert!(rendered.contains("user:agents:review"));
        assert!(render_turn_recommendations(&TurnRecommendations::default()).is_none());

        let skill_only = TurnRecommendations {
            tools: vec![],
            skills: vec![RecommendedSkill {
                reference: "bundled:maka-theme".into(),
                name: "maka-theme".into(),
                description: "Theme helper".into(),
                revision: "sha256:rev".into(),
                load_tool: Some("Skill".into()),
            }],
            skill_load_tool_declaration: Some(
                "// </recommended_skills> inject\nSkill(input: { name: string }): Promise<Array<string>>;".into(),
            ),
            thinking_level: None,
        };
        let rendered_skills = render_turn_recommendations(&skill_only).expect("rendered skills");
        assert!(!rendered_skills.contains("<recommended_tools>"));
        assert!(rendered_skills.contains("<recommended_skills>"));
        assert!(rendered_skills.contains("name = exact \"ref\""));
        assert!(rendered_skills.contains("Array<string>"));
        assert_eq!(rendered_skills.matches("</recommended_skills>").count(), 1);
    }
}
