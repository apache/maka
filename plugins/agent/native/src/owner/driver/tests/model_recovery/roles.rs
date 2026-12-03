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
use maka_agent_api::session::StoredSessionConfiguration;
use maka_mock_ai::MockAiBuilder;

async fn setup_role_host(
    rig: &mut Rig,
    base: &Path,
    base_url: String,
) -> TestResult<(Value, Value)> {
    let home = base.join("home");
    std::fs::create_dir_all(&home)?;
    let boot = bootstrap_with(base, base_url, |config| {
        config["assistant"] = json!({"home": home});
        config["permissions"] = json!({"access": "workspace_write", "requestPermissions": false});
    })
    .await?;
    attach(rig, &boot).await?;
    let client = rig.client.as_ref().unwrap();
    let catalog = call(client, "settings", "connections", json!({"kind": "start"})).await?;
    let connection = call(
        client,
        "settings",
        "create",
        json!({
            "expectedCatalogRevision": catalog["revision"],
            "connection": {
                "slug": "roles-fixture",
                "name": "Roles Fixture",
                "provider": {"packageId": "maka.providers", "entryId": "maka.providers", "scope": "profile", "name": "ollama"},
                "configuration": {"baseUrl": boot.base_url},
                "enabled": true,
                "enabledModelIds": ["llama3.2", "override-model"],
                "modelOverrides": {
                    "llama3.2": {"apiProtocol": "openai-chat-completions", "thinkingLevels": ["high"]},
                    "override-model": {"apiProtocol": "openai-chat-completions", "thinkingLevels": ["low", "high"]}
                }
            }
        }),
    )
    .await?;
    assert_eq!(connection["kind"], "committed", "{connection}");
    let conn_id = connection["connection"]["connectionId"].clone();
    let model = json!({"connectionId": conn_id, "modelId": "llama3.2"});
    Ok((connection["connection"].clone(), model))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_driven_roles_crud_precedence_and_offline_backend_edits() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let (conn, model) = setup_role_host(&mut rig, &base, "http://127.0.0.1:1/v1".into()).await?;
    let client = rig.client.as_ref().unwrap();
    let ws = json!({"kind": "directory", "path": base.join("workspace")});

    // Empty initially.
    let initial = call(client, "agent", "roles", json!({"workspace": ws})).await?;
    assert_eq!(initial["roles"], json!([]), "{initial}");

    // Save a personal role with native model + read_only + worktree + skills.
    let saved = call(
        client,
        "agent",
        "saveRole",
        json!({
            "slug": "reviewer",
            "location": "user:maka",
            "name": "Code Reviewer",
            "description": "Review diffs strictly",
            "instruction": "# Reviewer\nOnly analyze.",
            "backend": {
                "kind": "model",
                "connection": model["connectionId"],
                "modelId": "llama3.2",
                "thinkingLevel": "high"
            },
            "permissions": "read_only",
            "workspaceMode": "worktree",
            "skills": ["deep-code-review"],
            "enabled": true
        }),
    )
    .await?;
    assert_eq!(saved["kind"], "saved", "{saved}");
    let digest1 = saved["role"]["digest"].as_str().unwrap().to_owned();
    // Connection ID normalized to portable slug on disk, human-readable label resolved.
    assert_eq!(
        saved["role"]["summary"]["backend"]["connection"],
        "roles-fixture"
    );
    assert_eq!(
        saved["role"]["summary"]["backendDisplay"]["sourceName"],
        "Roles Fixture"
    );
    assert!(base.join("home/.maka/agents/reviewer.md").is_file());

    // Duplicate slug without expectedDigest returns slugConflict.
    let dup = call(
        client,
        "agent",
        "saveRole",
        json!({
            "slug": "reviewer",
            "location": "user:maka",
            "name": "Another Reviewer"
        }),
    )
    .await?;
    assert_eq!(dup["kind"], "slugConflict", "{dup}");

    // Save a project role with same slug -> overrides user role and leaves backend omitted (Follow default).
    let proj_saved = call(
        client,
        "agent",
        "saveRole",
        json!({
            "slug": "reviewer",
            "location": "project:maka",
            "workspace": ws,
            "name": "Project Reviewer",
            "permissions": "read_only"
        }),
    )
    .await?;
    assert_eq!(proj_saved["kind"], "saved", "{proj_saved}");
    assert!(base.join("workspace/.maka/agents/reviewer.md").is_file());

    let listed = call(client, "agent", "roles", json!({"workspace": ws})).await?;
    let roles = listed["roles"].as_array().unwrap();
    assert_eq!(roles.len(), 2, "{listed}");
    let project_entry = roles
        .iter()
        .find(|r| r["location"] == "project:maka")
        .unwrap();
    let user_entry = roles.iter().find(|r| r["location"] == "user:maka").unwrap();
    assert_eq!(project_entry["overridden"], false);
    assert_eq!(user_entry["overridden"], true);
    assert!(project_entry.get("backend").is_none());

    // Stale digest conflict.
    let conflict = call(
        client,
        "agent",
        "saveRole",
        json!({
            "slug": "reviewer",
            "location": "user:maka",
            "expectedDigest": "deadbeef",
            "name": "Stale"
        }),
    )
    .await?;
    assert_eq!(conflict["kind"], "conflict", "{conflict}");

    // Disable connection so user role's backend becomes unavailable, then verify user can STILL disable/rename it!
    let _catalog = call(client, "settings", "connections", json!({"kind": "start"})).await?;
    let updated_conn = call(
        client,
        "settings",
        "update",
        json!({
            "expected": {
                "connectionId": conn["connectionId"],
                "revision": conn["revision"]
            },
            "changes": {
                "enabled": false
            }
        }),
    )
    .await?;
    assert_eq!(updated_conn["kind"], "committed", "{updated_conn}");

    let disabled_ok = call(
        client,
        "agent",
        "saveRole",
        json!({
            "slug": "reviewer",
            "location": "user:maka",
            "expectedDigest": digest1,
            "name": "Code Reviewer (Paused)",
            "backend": {
                "kind": "model",
                "connection": "roles-fixture",
                "modelId": "llama3.2",
                "thinkingLevel": "high"
            },
            "enabled": false
        }),
    )
    .await?;
    assert_eq!(disabled_ok["kind"], "saved", "{disabled_ok}");
    assert_eq!(
        disabled_ok["role"]["summary"]["availability"]["kind"],
        "disabled"
    );

    // Delete both roles cleanly.
    let del = call(
        client,
        "agent",
        "deleteRole",
        json!({"slug": "reviewer", "location": "user:maka"}),
    )
    .await?;
    assert_eq!(del["kind"], "deleted", "{del}");
    assert!(!base.join("home/.maka/agents/reviewer.md").exists());

    let errors = rig.finish().await;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn role_execution_clips_permissions_allows_backend_override_and_injects_prompt_catalog()
-> TestResult<()> {
    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let mut provider = MockAiBuilder::new().interactive(1).start().await?;
    let mut observed = provider.take_interactive_rx().unwrap();
    let (_conn, model) = setup_role_host(&mut rig, &base, provider.base_url()).await?;
    let client = rig.client.as_ref().unwrap();
    let ws = json!({"kind": "directory", "path": base.join("workspace")});

    let saved = call(
        client,
        "agent",
        "saveRole",
        json!({
            "slug": "auditor",
            "location": "project:maka",
            "workspace": ws,
            "name": "Security Auditor",
            "description": "Audit security boundaries",
            "instruction": "Audit only. Never modify files.",
            "backend": {
                "kind": "model",
                "connection": "roles-fixture",
                "modelId": "llama3.2",
                "thinkingLevel": "high"
            },
            "permissions": "read_only",
            "skills": ["deep-code-review"],
            "enabled": true
        }),
    )
    .await?;
    assert_eq!(saved["kind"], "saved", "{saved}");

    // 1. Role creation clips workspace_write -> read_only and freezes AppliedRole.
    let created = call(
        client,
        "agent",
        "create",
        json!({
            "title": "Audit run",
            "labels": [],
            "role": "auditor",
            "workspace": ws
        }),
    )
    .await?;
    assert_eq!(created["kind"], "created", "{created}");
    assert_eq!(created["session"]["permissions"]["access"], "read_only");
    assert_eq!(created["session"]["appliedRole"]["slug"], "auditor");
    assert_eq!(
        created["session"]["appliedRole"]["backendSourceName"],
        "Roles Fixture"
    );
    assert_eq!(created["session"]["backend"]["modelId"], "llama3.2");

    // 2. Explicit backend override on creation is allowed (no PresetBackendConflict wall).
    let overridden = call(
        client,
        "agent",
        "create",
        json!({
            "title": "Audit override",
            "labels": [],
            "role": "auditor",
            "backend": {"kind": "model", "connectionId": model["connectionId"], "modelId": "override-model"},
            "workspace": ws
        }),
    )
    .await?;
    assert_eq!(overridden["kind"], "created", "{overridden}");
    assert_eq!(
        overridden["session"]["backend"]["modelId"],
        "override-model"
    );
    assert_eq!(overridden["session"]["permissions"]["access"], "read_only");

    // 3. Running a message on the role session injects role instruction, associated skills, AND available roles catalog.
    let session_id = created["session"]["id"].as_str().unwrap();
    let sent = call(
        client,
        "agent",
        "send",
        json!({"sessionId": session_id, "message": "Check auth"}),
    )
    .await?;
    assert_eq!(sent["kind"], "queued", "{sent}");
    let turn = observed.recv().await.ok_or("model request missing")?;
    let system_text = serde_json::to_string(&turn.request.raw_body).unwrap();
    assert!(
        system_text.contains("Audit only. Never modify files."),
        "{system_text}"
    );
    assert!(system_text.contains("deep-code-review"), "{system_text}");
    assert!(
        system_text.contains("Available Agent Roles"),
        "{system_text}"
    );
    assert!(system_text.contains("Security Auditor"), "{system_text}");
    turn.reply_text("Looks clean.");
    quiescent_message(client, session_id, &sent["messageId"]).await?;

    // Verify stored configuration uses appliedRole cleanly.
    let owner = rig.captured.lock().unwrap().clone().unwrap();
    let stored = owner
        .store
        .get_session::<StoredSessionConfiguration>(session_id)
        .await?
        .unwrap();
    assert_eq!(
        stored
            .configuration
            .applied_role
            .as_ref()
            .unwrap()
            .slug
            .as_str(),
        "auditor"
    );

    drop(provider);
    let errors = rig.finish().await;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_sqlite_presets_migrate_once_into_user_role_files() -> TestResult<()> {
    let mut rig = Rig::new()?;
    let base = rig.directory.path().to_path_buf();
    let (conn, _model) = setup_role_host(&mut rig, &base, "http://127.0.0.1:1/v1".into()).await?;
    let client = rig.client.as_ref().unwrap();
    let owner = rig.captured.lock().unwrap().clone().unwrap();

    // Seed a legacy row directly in agent_subagent_presets before roles() triggers migration.
    let conn_id = conn["connectionId"].as_str().unwrap().to_owned();
    let scope = owner.prefix.clone();
    struct SeedLegacyPreset {
        scope: String,
        conn_id: String,
    }
    impl maka_event_log::writeback::Statement for SeedLegacyPreset {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            connection: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            connection.execute(
                "INSERT INTO agent_subagent_presets (scope,id,revision,name,description,instruction,model_json,thinking_json,enabled)
                 VALUES (?1,?2,1,?3,?4,?5,?6,?7,1)",
                rusqlite::params![
                    self.scope,
                    Uuid::new_v4().to_string(),
                    "Legacy Reviewer",
                    "Migrated from SQLite",
                    "Check legacy compatibility.",
                    serde_json::to_string(&json!({"connectionId": self.conn_id, "modelId": "llama3.2"})).unwrap(),
                    serde_json::to_string(&json!("high")).unwrap(),
                ],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                changed: true,
                notification: maka_event_log::writeback::Notification::NONE,
            })
        }
        fn committed(value: ()) -> () {
            value
        }
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }
    owner
        .store
        .data_writer()?
        .write(SeedLegacyPreset { scope, conn_id })
        .await?;

    // Trigger a fresh Owner read via agent.roles.
    // Note: since legacy_presets_migrated OnceCell was not yet initialized, this runs the migration.
    let view = call(client, "agent", "roles", json!({})).await?;
    let roles = view["roles"].as_array().unwrap();
    let migrated = roles
        .iter()
        .find(|r| r["slug"] == "legacy-reviewer")
        .expect("legacy preset should appear as file-driven role");
    assert_eq!(migrated["name"], "Legacy Reviewer");
    assert_eq!(migrated["backend"]["connection"], "roles-fixture");
    assert_eq!(migrated["backendDisplay"]["sourceName"], "Roles Fixture");
    assert!(base.join("home/.maka/agents/legacy-reviewer.md").is_file());

    let detail = call(
        client,
        "agent",
        "role",
        json!({"slug": "legacy-reviewer", "location": "user:maka"}),
    )
    .await?;
    assert_eq!(detail["instruction"], "Check legacy compatibility.");
    let original_digest = detail["digest"].as_str().unwrap().to_owned();

    // Oversized (>256 KiB) save must be rejected before modifying the existing valid file on disk.
    let huge = "x".repeat(260 * 1024);
    let oversized = call(
        client,
        "agent",
        "saveRole",
        json!({
            "slug": "legacy-reviewer",
            "location": "user:maka",
            "expectedDigest": original_digest,
            "name": "Legacy Reviewer",
            "instruction": huge,
        }),
    )
    .await?;
    assert_eq!(oversized["kind"], "invalidInput");
    assert_eq!(oversized["field"], "instruction");
    let intact = call(
        client,
        "agent",
        "role",
        json!({"slug": "legacy-reviewer", "location": "user:maka"}),
    )
    .await?;
    assert_eq!(intact["instruction"], "Check legacy compatibility.");
    assert_eq!(intact["digest"], original_digest);

    let errors = rig.finish().await;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}
