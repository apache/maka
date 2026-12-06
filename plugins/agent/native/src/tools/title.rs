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

pub(crate) const RECALL_MATERIAL_PRESENTATION: &str = "maka.agent.Builtin@1/RecallMaterial";

use maka_agent_facts::display::Text;
use maka_agent_facts::read::{ReadInput, ReadRequest};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Read,
    Write,
    Edit,
    Patch,
    Glob,
    List,
    Fetch,
    Search,
    CreateSession,
    ForkSession,
    SendSession,
    ListNotes,
    ReadNote,
    WriteNote,
    CreateNote,
    EditNote,
    PatchNote,
    MoveNote,
}

impl Kind {
    pub(super) fn render(self, input: &Value) -> Option<Text> {
        // ToolCatalog has validated this already parsed input against its schema.
        let target = match self {
            Self::Read | Self::Write | Self::Edit | Self::List => input["path"].as_str(),
            Self::Patch => {
                let mut paths = maka_fs_tools::patch_paths(input["patch"].as_str()?)
                    .ok()?
                    .into_iter();
                let first = paths.next()?;
                let target = match paths.len() {
                    0 => first,
                    extra => format!("{first} (+{extra})"),
                };
                return self.render_target(&target, false);
            }
            Self::Glob => input["pattern"].as_str(),
            Self::Fetch => input["url"].as_str(),
            Self::CreateSession | Self::ForkSession => input["title"].as_str(),
            Self::SendSession => input["message"].as_str(),
            Self::Search | Self::ListNotes => input["query"].as_str(),
            Self::ReadNote | Self::EditNote | Self::PatchNote => input["id"].as_str(),
            Self::WriteNote => match input["action"].as_str() {
                Some("patch") => return Self::PatchNote.render(input),
                Some("move") => return Self::MoveNote.render(input),
                _ => input["title"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| input["id"].as_str()),
            },
            Self::CreateNote => input["title"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| input["id"].as_str()),
            Self::MoveNote => {
                let id = input["id"].as_str()?.trim();
                let target_id = input["targetId"].as_str()?.trim();
                if id.is_empty() || target_id.is_empty() {
                    return None;
                }
                return self.render_target(&format!("{id} → {target_id}"), false);
            }
        };
        let continuation = match self {
            Self::Read => ReadInput::deserialize(input)
                .ok()
                .and_then(|read| read.resolve().ok())
                .filter(ReadRequest::is_continuation),
            _ => None,
        };
        if matches!(self, Self::CreateSession)
            && input.get("forkFrom").is_some_and(Value::is_object)
        {
            return Self::ForkSession.render_target(target?, false);
        }
        let target = continuation
            .as_ref()
            .map_or(target, |read| Some(read.path()))?;
        if matches!(self, Self::SendSession) {
            let line = target.lines().find(|line| !line.trim().is_empty())?.trim();
            let mut chars = line.chars();
            let mut preview: String = chars.by_ref().take(96).collect();
            if chars.next().is_some() {
                preview.push('…');
            }
            return self.render_target(&preview, false);
        }
        self.render_target(target, continuation.is_some())
    }

    pub(crate) fn render_target(self, target: &str, continuation: bool) -> Option<Text> {
        let is_session_uri = matches!(self, Self::Read)
            && (target.starts_with("maka://session/") || target.starts_with("session:"));
        let target = Text::single_line(target)?.fallback;
        Some(Text::for_locales(|locale| {
            let action = match self {
                Self::Read if is_session_uri => {
                    maka_agent_facts::i18n::tool_title::read_session(locale)
                }
                Self::Read => maka_agent_facts::i18n::tool_title::read_file(locale),
                Self::Write => maka_agent_facts::i18n::tool_title::write_file(locale),
                Self::Edit => maka_agent_facts::i18n::tool_title::edit_file(locale),
                Self::Patch => maka_agent_facts::i18n::tool_title::patch_file(locale),
                Self::Glob => maka_agent_facts::i18n::tool_title::find_files(locale),
                Self::List => maka_agent_facts::i18n::tool_title::list_directory(locale),
                Self::Fetch => maka_agent_facts::i18n::tool_title::read_web_page(locale),
                Self::Search => maka_agent_facts::i18n::tool_title::search_web(locale),
                Self::CreateSession => {
                    maka_agent_facts::i18n::tool_title::create_conversation(locale)
                }
                Self::ForkSession => {
                    maka_agent_facts::i18n::tool_title::branch_conversation(locale)
                }
                Self::SendSession => {
                    maka_agent_facts::i18n::tool_title::send_message_to_agent(locale)
                }
                Self::ListNotes => maka_agent_facts::i18n::tool_title::search_notes(locale),
                Self::ReadNote => maka_agent_facts::i18n::tool_title::read_note(locale),
                Self::WriteNote => maka_agent_facts::i18n::tool_title::write_note(locale),
                Self::CreateNote => maka_agent_facts::i18n::tool_title::create_note(locale),
                Self::EditNote => maka_agent_facts::i18n::tool_title::edit_note(locale),
                Self::PatchNote => maka_agent_facts::i18n::tool_title::patch_note(locale),
                Self::MoveNote => maka_agent_facts::i18n::tool_title::move_note(locale),
            };
            if continuation {
                maka_agent_facts::i18n::tool_title::with_target_continued(locale, action, &target)
            } else {
                maka_agent_facts::i18n::tool_title::with_target(locale, action, &target)
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;
    use serde_json::json;

    #[test]
    fn notes_tool_titles_format_targets_and_skip_blank_queries() {
        assert_eq!(Kind::ListNotes.render(&json!({})), None);
        assert_eq!(Kind::ListNotes.render(&json!({ "query": "   " })), None);
        assert_eq!(
            Kind::ListNotes
                .render(&json!({ "query": "jemalloc" }))
                .map(|t| t.fallback),
            Some("Search notes · jemalloc".to_owned()),
        );
        assert_eq!(
            Kind::ReadNote
                .render(&json!({ "id": "specs/overview" }))
                .map(|t| t.fallback),
            Some("Read note · specs/overview".to_owned()),
        );
        assert_eq!(
            Kind::CreateNote
                .render(&json!({ "title": "Benchmarks", "id": "bench" }))
                .map(|t| t.fallback),
            Some("Create note · Benchmarks".to_owned()),
        );
        assert_eq!(
            Kind::CreateNote
                .render(&json!({ "title": "  ", "id": "specs/bench" }))
                .map(|t| t.fallback),
            Some("Create note · specs/bench".to_owned()),
        );
        assert_eq!(
            Kind::EditNote
                .render(&json!({ "id": "specs/overview" }))
                .map(|t| t.fallback),
            Some("Edit note · specs/overview".to_owned()),
        );
        assert_eq!(
            Kind::PatchNote
                .render(&json!({ "id": "specs/overview" }))
                .map(|t| t.fallback),
            Some("Patch note · specs/overview".to_owned()),
        );
        assert_eq!(
            Kind::MoveNote
                .render(&json!({ "id": "drafts/a", "targetId": "specs/a" }))
                .map(|t| t.fallback),
            Some("Move note · drafts/a → specs/a".to_owned()),
        );
        assert_eq!(
            Kind::WriteNote
                .render(&json!({ "title": "Spec", "content": "# Spec" }))
                .map(|t| t.fallback),
            Some("Write note · Spec".to_owned()),
        );
        assert_eq!(
            Kind::WriteNote
                .render(&json!({ "action": "patch", "id": "specs/a", "oldString": "x", "newString": "y" }))
                .map(|t| t.fallback),
            Some("Patch note · specs/a".to_owned()),
        );
        assert_eq!(
            Kind::WriteNote
                .render(&json!({ "action": "move", "id": "drafts/a", "targetId": "specs/a" }))
                .map(|t| t.fallback),
            Some("Move note · drafts/a → specs/a".to_owned()),
        );
    }
}
