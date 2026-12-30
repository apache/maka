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
    PatchNote,
    MoveNote,
    AgentRole,
    ManageMemory,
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
            Self::ReadNote => input["id"].as_str(),
            Self::PatchNote => {
                if let Some(patch) = input["patch"].as_str()
                    && let Ok(paths) = maka_fs_tools::patch_paths(patch)
                {
                    let mut iter = paths.into_iter();
                    if let Some(first) = iter.next() {
                        let target = match iter.len() {
                            0 => first,
                            extra => format!("{first} (+{extra})"),
                        };
                        return self.render_target(&target, false);
                    }
                }
                if let Some(moves) = input["moves"].as_array()
                    && let Some(first) = moves.first()
                    && let (Some(from), Some(to)) = (first["from"].as_str(), first["to"].as_str())
                {
                    let target = match moves.len() {
                        1 => format!("{from} → {to}"),
                        n => format!("{from} → {to} (+{})", n - 1),
                    };
                    return self.render_target(&target, false);
                }
                input["id"].as_str()
            }
            Self::WriteNote => match input["action"].as_str() {
                Some("patch") => return Self::PatchNote.render(input),
                Some("move") => return Self::MoveNote.render(input),
                _ => input["title"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| input["id"].as_str()),
            },
            Self::MoveNote => {
                let id = input["id"].as_str()?.trim();
                let target_id = input["targetId"].as_str()?.trim();
                if id.is_empty() || target_id.is_empty() {
                    return None;
                }
                return self.render_target(&format!("{id} → {target_id}"), false);
            }
            Self::AgentRole => return render_agent_role_title(input),
            Self::ManageMemory => return render_manage_memory_title(input),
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
            && (target.starts_with("maka://session/")
                || target.starts_with("session:")
                || target.starts_with(maka_agent_facts::read::EXTERNAL_HISTORY_RESOURCE_PREFIX));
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
                Self::PatchNote => maka_agent_facts::i18n::tool_title::patch_note(locale),
                Self::MoveNote => maka_agent_facts::i18n::tool_title::move_note(locale),
                Self::AgentRole => unreachable!("AgentRole renders via render_agent_role_title"),
                Self::ManageMemory => {
                    unreachable!("ManageMemory renders via render_manage_memory_title")
                }
            };
            if continuation {
                maka_agent_facts::i18n::tool_title::with_target_continued(locale, action, &target)
            } else {
                maka_agent_facts::i18n::tool_title::with_target(locale, action, &target)
            }
        }))
    }
}

fn render_agent_role_title(input: &Value) -> Option<Text> {
    let action = input["action"].as_str()?;
    let slug = input["slug"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = input["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let rename_from = input["renameFrom"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let target = match action {
        "list" => None,
        "read" | "delete" => slug.map(str::to_owned),
        "save" => match (rename_from, slug) {
            (Some(from), Some(to)) if from != to => Some(format!("{from} → {to}")),
            _ => name.or(slug).map(str::to_owned),
        },
        _ => return None,
    };
    let target = target.and_then(|t| Text::single_line(&t).map(|line| line.fallback));
    Some(Text::for_locales(|locale| {
        let verb = match action {
            "list" => maka_agent_facts::i18n::tool_title::list_agent_roles(locale),
            "read" => maka_agent_facts::i18n::tool_title::read_agent_role(locale),
            "save" => maka_agent_facts::i18n::tool_title::save_agent_role(locale),
            "delete" => maka_agent_facts::i18n::tool_title::delete_agent_role(locale),
            _ => unreachable!("validated action"),
        };
        match target.as_deref() {
            Some(target) => maka_agent_facts::i18n::tool_title::with_target(locale, verb, target),
            None => verb.to_owned(),
        }
    }))
}

fn render_manage_memory_title(input: &Value) -> Option<Text> {
    let action = input["action"].as_str()?;
    let id = input["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(maka_agent_facts::memory::short_memory_id);
    let preview = input["content"]
        .as_str()
        .and_then(Text::single_line)
        .map(|line| {
            let mut chars = line.fallback.chars();
            let head: String = chars.by_ref().take(72).collect();
            if chars.next().is_some() {
                format!("{head}…")
            } else {
                head
            }
        });
    let query = input["query"]
        .as_str()
        .and_then(Text::single_line)
        .map(|line| line.fallback);
    let target = match action {
        "add" => preview,
        "update" => match (id, preview) {
            (Some(id), Some(preview)) => Some(format!("{id} · {preview}")),
            (Some(id), None) => Some(id),
            (None, Some(preview)) => Some(preview),
            (None, None) => None,
        },
        "delete" => id,
        "list" => query,
        _ => return None,
    };
    Some(Text::for_locales(|locale| {
        let verb = match action {
            "add" => maka_agent_facts::i18n::tool_title::add_memory(locale),
            "update" => maka_agent_facts::i18n::tool_title::update_memory(locale),
            "delete" => maka_agent_facts::i18n::tool_title::delete_memory(locale),
            "list" => maka_agent_facts::i18n::tool_title::list_memories(locale),
            _ => unreachable!("validated action"),
        };
        match target.as_deref() {
            Some(target) => maka_agent_facts::i18n::tool_title::with_target(locale, verb, target),
            None => verb.to_owned(),
        }
    }))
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
            Kind::WriteNote
                .render(&json!({ "title": "Spec", "content": "# Spec" }))
                .map(|t| t.fallback),
            Some("Write note · Spec".to_owned()),
        );
        assert_eq!(
            Kind::WriteNote
                .render(&json!({ "title": "  ", "id": "specs/bench" }))
                .map(|t| t.fallback),
            Some("Write note · specs/bench".to_owned()),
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

    #[test]
    fn agent_role_tool_titles_cover_all_actions_and_rename() {
        assert_eq!(
            Kind::AgentRole
                .render(&json!({ "action": "list" }))
                .map(|t| t.fallback),
            Some("List agent roles".to_owned()),
        );
        assert_eq!(
            Kind::AgentRole
                .render(&json!({ "action": "read", "slug": "neon-reviewer" }))
                .map(|t| t.fallback),
            Some("Read agent role · neon-reviewer".to_owned()),
        );
        assert_eq!(
            Kind::AgentRole
                .render(
                    &json!({ "action": "save", "slug": "neon-reviewer", "name": "Neon Reviewer" })
                )
                .map(|t| t.fallback),
            Some("Save agent role · Neon Reviewer".to_owned()),
        );
        assert_eq!(
            Kind::AgentRole
                .render(&json!({ "action": "save", "slug": "neon-reviewer", "name": "   " }))
                .map(|t| t.fallback),
            Some("Save agent role · neon-reviewer".to_owned()),
        );
        assert_eq!(
            Kind::AgentRole
                .render(&json!({
                    "action": "save",
                    "renameFrom": "old-reviewer",
                    "slug": "neon-reviewer",
                    "name": "Neon Reviewer"
                }))
                .map(|t| t.fallback),
            Some("Save agent role · old-reviewer → neon-reviewer".to_owned()),
        );
        assert_eq!(
            Kind::AgentRole
                .render(&json!({ "action": "delete", "slug": "old-reviewer" }))
                .map(|t| t.fallback),
            Some("Delete agent role · old-reviewer".to_owned()),
        );
        assert_eq!(Kind::AgentRole.render(&json!({})), None);
        assert_eq!(
            Kind::AgentRole.render(&json!({ "action": "unknown" })),
            None
        );
    }

    #[test]
    fn manage_memory_tool_titles_cover_all_actions() {
        assert_eq!(
            Kind::ManageMemory
                .render(&json!({ "action": "add", "content": "Prefer concise deployment reports" }))
                .map(|t| t.fallback),
            Some("Add memory · Prefer concise deployment reports".to_owned()),
        );
        assert_eq!(
            Kind::ManageMemory
                .render(
                    &json!({ "action": "update", "id": "m_9f3a2c10", "content": "Updated fact" })
                )
                .map(|t| t.fallback),
            Some("Update memory · m_9f3a2c10 · Updated fact".to_owned()),
        );
        assert_eq!(
            Kind::ManageMemory
                .render(&json!({ "action": "delete", "id": "9f3a2c10aabbccdd" }))
                .map(|t| t.fallback),
            Some("Delete memory · m_9f3a2c10".to_owned()),
        );
        assert_eq!(
            Kind::ManageMemory
                .render(&json!({ "action": "list" }))
                .map(|t| t.fallback),
            Some("List memories".to_owned()),
        );
        assert_eq!(
            Kind::ManageMemory
                .render(&json!({ "action": "list", "query": "rust" }))
                .map(|t| t.fallback),
            Some("List memories · rust".to_owned()),
        );
        assert_eq!(Kind::ManageMemory.render(&json!({})), None);
        assert_eq!(
            Kind::ManageMemory.render(&json!({ "action": "unknown" })),
            None
        );
    }
}
