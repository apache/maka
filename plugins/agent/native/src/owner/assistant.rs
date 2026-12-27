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
use cap_std::fs::{Dir, OpenOptions};
use maka_assistant::instructions::{
    InstructionFile, WorkspaceInstruction, parse_instruction_files,
};
use std::{io::Read, path::Path};

pub(super) fn open_home(
    configuration: Option<&AssistantConfiguration>,
) -> Result<Option<Arc<Dir>>, String> {
    configuration
        .and_then(|configuration| configuration.home.as_ref())
        .map(|home| {
            if !Path::new(home).is_absolute() {
                return Err("agent_instruction_home_invalid".into());
            }
            Dir::open_ambient_dir(home, cap_std::ambient_authority())
                .map(Arc::new)
                .map_err(|_| "agent_instruction_home_unavailable".into())
        })
        .transpose()
}

fn read(directory: &Dir, agents: bool) -> Vec<WorkspaceInstruction> {
    let mut sources = Vec::new();
    for name in [
        InstructionFile::Agents,
        InstructionFile::Claude,
        InstructionFile::Gemini,
    ]
    .into_iter()
    .filter(|name| agents || *name != InstructionFile::Agents)
    {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        // Relative capability opens cannot follow a link outside this directory.
        let Ok(file) = directory.open_with(name.name(), &options) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let length = metadata.len();
        let mut bytes = Vec::new();
        if (&file).take(length).read_to_end(&mut bytes).is_ok()
            && u64::try_from(bytes.len()).ok() == Some(length)
        {
            sources.push((name, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    parse_instruction_files(sources)
}

impl Owner {
    async fn append_user_instructions(
        &self,
        text: &mut String,
        workspace: Option<&Workspace>,
        snapshot: &RuntimePolicySnapshot,
        language: Language,
    ) -> Result<(), String> {
        let (global_instruction, instructions) = if snapshot.policy.workspace_instructions.enabled {
            let project = match workspace {
                Some(workspace) => {
                    Some(workspace::open_workspace(workspace, &self.managed_worktrees).await?)
                }
                None => None,
            };
            let home = self.instruction_home.clone();
            tokio::task::spawn_blocking(move || {
                let mut global_instruction = String::new();
                if let Some(home) = &home
                    && let Ok(source) = global_instructions::selected(home)
                    && let Ok(Some(text)) = global_instructions::read_selected(home, source)
                {
                    global_instruction = parse_instruction_files([(
                        InstructionFile::Agents,
                        String::from_utf8_lossy(&text).into_owned(),
                    )])
                    .pop()
                    .map(|instruction| instruction.text)
                    .unwrap_or_default();
                }
                let Some(project) = project else {
                    return Ok((global_instruction, String::new()));
                };
                let global = home
                    .and_then(|home| home.open_dir(".maka").ok())
                    .map(|directory| read(&directory, false))
                    .unwrap_or_default();
                Ok::<_, String>((
                    global_instruction,
                    maka_assistant::prompt::workspace::render(
                        global,
                        read(&project, true),
                        language,
                    ),
                ))
            })
            .await
            .map_err(|_| "agent_instructions_unavailable")??
        } else {
            (String::new(), String::new())
        };
        maka_assistant::prompt::append_instructions(
            text,
            language,
            &snapshot.policy.personalization.display_name,
            &global_instruction,
            &instructions,
        );
        Ok(())
    }
}

fn apply_behavior_sections(
    mut text: String,
    policy_revision: u64,
    source_revision: &SourceRevision,
    language: Language,
    role: Option<&maka_agent_api::role::AppliedRole>,
    session_system_prompt: Option<&str>,
    available_roles_section: &str,
) -> Result<Option<SystemPrompt>, String> {
    if let Some(role) = role {
        let has_instruction = !role.instruction.trim().is_empty();
        if has_instruction || !role.skills.is_empty() {
            text.push_str(maka_agent_facts::i18n::assistant::session_role_heading(
                language,
            ));
        }
        if has_instruction {
            text.push_str(&role.instruction);
        }
        if !role.skills.is_empty() {
            let heading = maka_agent_facts::i18n::assistant::role_skills_heading(language);
            text.push_str(if has_instruction {
                heading
            } else {
                heading.trim_start_matches('\n')
            });
            text.push_str(&role.skills.join(", "));
        }
    }
    if let Some(instructions) = session_system_prompt
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        text.push_str(maka_agent_facts::i18n::assistant::session_system_prompt_heading(language));
        text.push_str("<session_instructions>\n");
        text.push_str(instructions);
        text.push_str("\n</session_instructions>");
    }
    text.push_str(available_roles_section);
    if text.is_empty() {
        return Ok(None);
    }
    let mut source = source_revision.clone();
    source.kind = SourceKind::PromptSection;
    let prompt = SystemPrompt {
        text,
        policy_revision,
        sources: vec![source],
    };
    prompt.validate().map_err(|_| "agent_prompt_invalid")?;
    Ok(Some(prompt))
}

impl Owner {
    #[expect(
        clippy::too_many_arguments,
        reason = "behavior capture combines policy snapshot, workspace, role, and session instructions at admission"
    )]
    pub(super) async fn capture_behavior(
        &self,
        mut text: String,
        workspace: Option<&Workspace>,
        role_workspace: Option<&Workspace>,
        snapshot: &RuntimePolicySnapshot,
        language: Language,
        role: Option<&maka_agent_api::role::AppliedRole>,
        session_system_prompt: Option<&str>,
        advertise_roles: bool,
    ) -> Result<Option<SystemPrompt>, String> {
        if self.settings.assistant.is_some() {
            self.append_user_instructions(&mut text, workspace, snapshot, language)
                .await?;
        }
        let roles_section = if advertise_roles {
            let available = self
                .available_roles_for_prompt(role_workspace)
                .await
                .unwrap_or_default();
            super::roles::format_available_roles_prompt(&available, language)
        } else {
            String::new()
        };
        apply_behavior_sections(
            text,
            snapshot.revision,
            &self.revision,
            language,
            role,
            session_system_prompt,
            &roles_section,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_api::role::{
        AppliedRole, RoleLocation, RolePermissions, RoleSlug, RoleWorkspace,
    };

    fn test_source() -> SourceRevision {
        SourceRevision {
            kind: SourceKind::PromptSection,
            name: "test".into(),
            package_id: "maka.agent".into(),
            entry_id: "agent".into(),
            activation: "1".into(),
            revision: "1".into(),
        }
    }

    fn base_prompt(text: &str) -> SystemPrompt {
        SystemPrompt {
            text: text.into(),
            policy_revision: 3,
            sources: vec![test_source()],
        }
    }

    fn test_role(instruction: &str) -> AppliedRole {
        AppliedRole {
            slug: RoleSlug::parse("reviewer").expect("valid slug"),
            name: "Reviewer".into(),
            description: "Code reviewer".into(),
            location: Some(RoleLocation::ProjectMaka),
            instruction: instruction.into(),
            backend: None,
            backend_label: None,
            backend_source_name: None,
            permissions: RolePermissions::default(),
            workspace: RoleWorkspace::default(),
            skills: vec![],
        }
    }

    #[test]
    fn unset_or_blank_session_system_prompt_leaves_prompt_unchanged() {
        let base = base_prompt("Base instructions\n\nWorkspace AGENTS.md");
        let unchanged = apply_behavior_sections(
            base.text.clone(),
            3,
            &test_source(),
            Language::EN,
            None,
            None,
            "",
        )
        .expect("compose without session prompt");
        assert_eq!(unchanged, Some(base.clone()));

        let blank = apply_behavior_sections(
            base.text.clone(),
            3,
            &test_source(),
            Language::EN,
            None,
            Some("   \n\t "),
            "",
        )
        .expect("compose with blank session prompt");
        assert_eq!(blank, Some(base));

        let empty_base = apply_behavior_sections(
            String::new(),
            3,
            &test_source(),
            Language::EN,
            None,
            None,
            "",
        )
        .expect("empty base without session prompt");
        assert_eq!(empty_base, None);
    }

    #[test]
    fn skills_only_role_has_one_blank_line_before_skills() {
        for language in Language::all() {
            for instruction in ["", "  \n\t"] {
                let mut role = test_role(instruction);
                role.skills = vec!["review".into()];
                let prompt = apply_behavior_sections(
                    String::from("Core"),
                    3,
                    &test_source(),
                    language,
                    Some(&role),
                    None,
                    "",
                )
                .expect("compose skills-only role")
                .expect("role prompt");
                let (intro, skills) = prompt.text.rsplit_once("\n\n").expect("skills paragraph");
                assert_eq!(intro, intro.trim_end());
                assert_eq!(skills, skills.trim_start());
                assert!(skills.ends_with("review"));
            }
        }
    }

    #[test]
    fn instructions_precede_role_and_skill_catalogs_for_both_kinds_of_session() {
        use maka_agent_api::role::{RoleAvailability, RoleScope, RoleSummary};
        use maka_agent_facts::input::{InputReceipt, MessageInput, RunInput};

        let reviewer = RoleSummary {
            slug: RoleSlug::parse("reviewer").unwrap(),
            name: "Reviewer".into(),
            description: "Code review".into(),
            location: RoleLocation::UserMaka,
            scope: RoleScope::User,
            path: "reviewer.md".into(),
            enabled: true,
            availability: RoleAvailability::Available,
            permissions: RolePermissions::Inherit,
            workspace: RoleWorkspace::Same,
            backend: None,
            backend_display: None,
            host_capability_ceiling: None,
            skills: vec![],
            overridden: false,
        };
        let author = RoleSummary {
            slug: RoleSlug::parse("author").unwrap(),
            name: "Author".into(),
            description: String::new(),
            path: "author.md".into(),
            ..reviewer.clone()
        };
        let catalog = roles::format_available_roles_prompt(&[author, reviewer], Language::EN);

        let mut content = MessageInput::from("hello");
        content.preparation.push(InputReceipt {
            source: SourceRevision {
                kind: SourceKind::Input,
                name: "maka.agent.skills".into(),
                ..test_source()
            },
            receipt: serde_json::json!({
                "revision": "1",
                "metadataPrompt": "Available skills",
                "invocation": {"loaded": [], "failed": [], "receipts": []}
            }),
        });
        let input = RunInput::Message {
            content,
            request_fingerprint: None,
            source_messages: vec![],
        };
        for (mut text, identity) in [
            (baka::baka_prompt(Language::EN, &[], None), "You are Baka"),
            (
                baka::ordinary_prompt(Language::EN, &baka::prompt_settings(), None, false),
                "You are Maka",
            ),
        ] {
            maka_assistant::prompt::append_instructions(
                &mut text,
                Language::EN,
                " Ada ",
                "Global",
                "Workspace AGENTS.md",
            );
            let mut prompt = apply_behavior_sections(
                text,
                3,
                &test_source(),
                Language::EN,
                Some(&test_role("Check error handling carefully.")),
                Some("  Reply in concise bullet points.  "),
                &catalog,
            )
            .expect("compose with session prompt");
            driver_model::merge_input_skills(&mut prompt, &input).expect("append skills");
            driver_model::merge_input_skills(&mut prompt, &input).expect("reuse skills");

            let text = prompt.expect("composed prompt").text;
            assert!(text.starts_with(identity), "{text}");
            assert_eq!(text.matches("You are ").count(), 1, "{text}");
            let mut rest = text.as_str();
            for section in [
                r#"{"displayName":"Ada"}"#,
                "<global_instruction>\nGlobal\n</global_instruction>",
                "Workspace AGENTS.md",
                "Check error handling carefully.",
                "# Session instructions",
                "<session_instructions>\nReply in concise bullet points.\n</session_instructions>",
                "# Available Agent Roles",
                "- `author` (Author)\n- `reviewer` (Reviewer): Code review\n\nAvailable skills",
            ] {
                assert_eq!(text.matches(section).count(), 1, "{section}: {text}");
                rest = rest.split_once(section).expect("section in order").1;
            }
            assert!(rest.is_empty(), "{rest}");
        }
    }

    #[test]
    fn session_system_prompt_creates_valid_prompt_without_base_instructions() {
        let composed = apply_behavior_sections(
            String::new(),
            7,
            &test_source(),
            Language::ZH_CN,
            None,
            Some("始终使用中文简短回复。"),
            "",
        )
        .expect("compose from None base")
        .expect("prompt must be created");

        assert_eq!(composed.policy_revision, 7);
        assert!(!composed.sources.is_empty());
        assert!(composed.text.contains("# 会话级系统提示词"));
        assert!(
            composed.text.contains(
                "<session_instructions>\n始终使用中文简短回复。\n</session_instructions>"
            )
        );
        composed.validate().expect("composed prompt must validate");
    }
}
