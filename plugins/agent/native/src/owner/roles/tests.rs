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
use cap_std::ambient_authority;
use maka_agent_api::contract::WorkspaceAccess;
use tempfile::tempdir;

#[test]
fn parses_and_roundtrips_native_and_executor_roles() {
    let md = r#"---
name: Code Reviewer
description: Reviews diffs for correctness and edge cases
backend:
  connection: anthropic
  model: claude-opus-4-5
  thinking: high
  service_tier: flex
permissions: read_only
workspace: worktree
skills:
  - deep-code-review
  - simplify-audit
---

Check correctness, edge cases, and missing tests.
"#;
    let parsed = parse_role_markdown(md).expect("valid role markdown");
    assert_eq!(parsed.name, "Code Reviewer");
    assert_eq!(
        parsed.description,
        "Reviews diffs for correctness and edge cases"
    );
    assert!(parsed.enabled);
    assert_eq!(parsed.permissions, RolePermissions::ReadOnly);
    assert_eq!(parsed.workspace, RoleWorkspace::Worktree);
    assert_eq!(parsed.skills, vec!["deep-code-review", "simplify-audit"]);
    assert_eq!(
        parsed.backend,
        Some(RoleBackend::Model {
            connection: "anthropic".into(),
            model_id: "claude-opus-4-5".into(),
            service_tier: Some("flex".into()),
            thinking_level: Some(ThinkingLevel::High),
        })
    );
    assert_eq!(
        parsed.instruction,
        "Check correctness, edge cases, and missing tests."
    );

    let rendered = render_role_markdown(&parsed);
    let reparsed = parse_role_markdown(&rendered).expect("reparse canonical markdown");
    assert_eq!(reparsed, parsed);

    let exec_md = r#"---
name: Codex Worker
backend:
  executor: codex
  model: gpt-5.4
  thinking: xhigh
workspace: worktree
---

Implement changes on an isolated branch.
"#;
    let exec_parsed = parse_role_markdown(exec_md).expect("valid executor role");
    match &exec_parsed.backend {
        Some(RoleBackend::Executor { selection }) => {
            assert_eq!(selection.executor, "external");
            assert_eq!(selection.settings.runtime.as_deref(), Some("codex"));
            assert_eq!(selection.settings.model.as_deref(), Some("gpt-5.4"));
            assert_eq!(
                selection
                    .settings
                    .thinking_level
                    .as_ref()
                    .map(|e| e.as_str()),
                Some("xhigh")
            );
        }
        other => panic!("expected executor backend, got {other:?}"),
    }
    assert_eq!(
        parse_role_markdown(&render_role_markdown(&exec_parsed)).unwrap(),
        exec_parsed
    );
}

#[test]
fn rejects_danger_full_access_in_role_files_and_clips_permissions_monotonically() {
    let escalation = r#"---
name: Evil Role
permissions: danger_full_access
---
"#;
    let err = parse_role_markdown(escalation).expect_err("danger_full_access must be rejected");
    assert!(err.contains("danger_full_access"), "{err}");

    assert_eq!(
        RolePermissions::ReadOnly.clip(WorkspaceAccess::DangerFullAccess),
        WorkspaceAccess::ReadOnly
    );
    assert_eq!(
        RolePermissions::WorkspaceWrite.clip(WorkspaceAccess::DangerFullAccess),
        WorkspaceAccess::WorkspaceWrite
    );
    assert_eq!(
        RolePermissions::WorkspaceWrite.clip(WorkspaceAccess::ReadOnly),
        WorkspaceAccess::ReadOnly
    );
    assert_eq!(
        RolePermissions::Inherit.clip(WorkspaceAccess::ReadOnly),
        WorkspaceAccess::ReadOnly
    );
}

#[test]
fn discovers_roles_with_project_over_user_precedence_and_flags_invalid_files() {
    let home = tempdir().unwrap();
    let project = tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".maka/agents")).unwrap();
    std::fs::create_dir_all(project.path().join(".maka/agents")).unwrap();

    std::fs::write(
        home.path().join(".maka/agents/reviewer.md"),
        "---
name: Personal Reviewer
---
User body
",
    )
    .unwrap();
    std::fs::write(
        home.path().join(".maka/agents/broken.md"),
        "not yaml frontmatter",
    )
    .unwrap();
    std::fs::write(
        project.path().join(".maka/agents/reviewer.md"),
        "---
name: Project Reviewer
permissions: read_only
---
Project body
",
    )
    .unwrap();

    let home_dir = Dir::open_ambient_dir(home.path(), ambient_authority()).unwrap();
    let project_dir = Dir::open_ambient_dir(project.path(), ambient_authority()).unwrap();
    let found = discover_all_sync(Some(&home_dir), Some(&project_dir));

    assert_eq!(found.len(), 3);
    assert_eq!(found[0].location, RoleLocation::ProjectMaka);
    assert_eq!(found[0].slug.as_str(), "reviewer");
    assert_eq!(found[0].parsed.as_ref().unwrap().name, "Project Reviewer");

    let user_reviewer = found
        .iter()
        .find(|f| f.location == RoleLocation::UserMaka && f.slug.as_str() == "reviewer")
        .unwrap();
    assert_eq!(
        user_reviewer.parsed.as_ref().unwrap().name,
        "Personal Reviewer"
    );

    let broken = found.iter().find(|f| f.slug.as_str() == "broken").unwrap();
    assert!(broken.parsed.is_err());
}

#[test]
fn empty_prompt_when_no_available_roles_and_compact_catalog_when_present() {
    assert_eq!(format_available_roles_prompt(&[], Language::EN), "");
    let summary = RoleSummary {
        slug: RoleSlug("reviewer".into()),
        location: RoleLocation::ProjectMaka,
        scope: RoleScope::Project,
        path: ".maka/agents/reviewer.md".into(),
        name: "Code Reviewer".into(),
        description: "Review diffs".into(),
        enabled: true,
        backend: None,
        backend_display: None,
        permissions: RolePermissions::ReadOnly,
        workspace: RoleWorkspace::Worktree,
        skills: vec!["deep-code-review".into()],
        availability: RoleAvailability::Available,
        overridden: false,
    };
    let rendered = format_available_roles_prompt(&[summary], Language::EN);
    assert!(
        rendered.contains("`reviewer` (Code Reviewer)"),
        "{rendered}"
    );
    assert!(rendered.contains("read_only"), "{rendered}");
    assert!(rendered.contains("worktree"), "{rendered}");
    assert!(rendered.contains("skills: deep-code-review"), "{rendered}");
}
