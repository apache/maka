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

use crate::support::root;
use maka_agent_facts::configuration::policy::*;
use maka_config::{ConfigError, ConfigurationStore};
use maka_event_log::root::RootOwner;
use std::{
    future::Future,
    task::{Context, Poll, Waker},
};

fn database(owner: &RootOwner) -> rusqlite::Connection {
    rusqlite::Connection::open(owner.canonical_path().join("configuration-rust.sqlite")).unwrap()
}

fn count(database: &rusqlite::Connection) -> i64 {
    database
        .query_row("SELECT COUNT(*) FROM runtime_policy", [], |row| row.get(0))
        .unwrap()
}

#[tokio::test]
async fn proxy_policy_and_password_commit_together_with_cas_noops_and_rollback() {
    use maka_agent_facts::configuration::CredentialState;
    use maka_agent_facts::configuration::CredentialVersionBasis;
    use network_update::{CredentialTarget, CredentialUpdate, Update, UpdateResult};
    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let db = database(&owner);
    let original = store.runtime_policy().await.unwrap();
    let proxy = NetworkProxy {
        enabled: true,
        auth_enabled: true,
        username: "user".into(),
        ..original.policy.network_proxy.clone()
    };
    let mut input = Update {
        expected_policy_revision: 0,
        expected_credential: None,
        network_proxy: proxy.clone(),
        credential: CredentialUpdate::Replace {
            secret: "first".into(),
            expected_target: Some(CredentialTarget::from_proxy(&original.policy.network_proxy)),
        },
    };
    let committed = store.update_network_proxy(input.clone(), 1).await.unwrap();
    let UpdateResult::Committed {
        revision: 1,
        credential_status,
    } = &committed
    else {
        panic!("{committed:?}")
    };
    let CredentialState::Configured {
        credential_id,
        revision,
        ..
    } = &credential_status.state
    else {
        panic!("configured")
    };
    let basis = CredentialVersionBasis {
        locator: network_update::locator(),
        credential_id: credential_id.clone(),
        revision: *revision,
    };
    assert!(matches!(
        store.update_network_proxy(input.clone(), 2).await.unwrap(),
        UpdateResult::RevisionConflict { .. }
    ));
    input.expected_policy_revision = 1;
    input.credential = CredentialUpdate::Replace {
        secret: "first".into(),
        expected_target: Some(CredentialTarget::from_proxy(&proxy)),
    };
    assert!(matches!(
        store.update_network_proxy(input.clone(), 2).await.unwrap(),
        UpdateResult::CredentialStale { .. }
    ));
    input.expected_credential = Some(basis.clone());
    assert_eq!(
        store.update_network_proxy(input.clone(), 2).await.unwrap(),
        committed
    );
    input.credential = CredentialUpdate::Replace {
        secret: "second".into(),
        expected_target: Some(CredentialTarget::from_proxy(&original.policy.network_proxy)),
    };
    assert!(matches!(
        store.update_network_proxy(input.clone(), 2).await.unwrap(),
        UpdateResult::ProxyTargetMismatch { .. }
    ));
    input.credential = CredentialUpdate::Replace {
        secret: "second".into(),
        expected_target: None,
    };
    input.network_proxy.port += 1;
    // Fail the final policy write after the password write: both must roll back.
    db.execute_batch("CREATE TRIGGER reject_proxy_update BEFORE UPDATE ON runtime_policy BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
    assert!(store.update_network_proxy(input.clone(), 2).await.is_err());
    assert_eq!(
        store.runtime_policy().await.unwrap().policy.network_proxy,
        proxy
    );
    assert_eq!(
        store
            .network_configuration()
            .await
            .unwrap()
            .password
            .as_deref(),
        Some("first")
    );
    db.execute_batch("DROP TRIGGER reject_proxy_update")
        .unwrap();
    input.network_proxy = original.policy.network_proxy;
    input.credential = CredentialUpdate::Delete {};
    assert!(matches!(
        store.update_network_proxy(input, 3).await.unwrap(),
        UpdateResult::Committed { revision: 2, .. }
    ));
    store.close().await.unwrap();
    let reopened = ConfigurationStore::for_root(owner).await.unwrap();
    assert_eq!(reopened.runtime_policy().await.unwrap().revision, 2);
    assert!(
        reopened
            .network_configuration()
            .await
            .unwrap()
            .password
            .is_none()
    );
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn real_commit_failure_is_unknown_and_cancelled_accepted_write_still_commits() {
    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let db = database(&owner);
    // The statement succeeds, but its deferred FK makes SQLite COMMIT fail.
    db.execute_batch(
        "CREATE TABLE fault_parent(id INTEGER PRIMARY KEY);
         CREATE TABLE fault_child(id INTEGER REFERENCES fault_parent(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER fail_policy_commit AFTER INSERT ON runtime_policy BEGIN
             INSERT INTO fault_child VALUES(1);
         END;"
    ).unwrap();
    assert!(matches!(
        store.set_chat_defaults(0, ChatDefaults::default()).await,
        Err(ConfigError::CommitUnknown)
    ));
    assert_eq!(store.runtime_policy().await.unwrap().revision, 0);
    assert_eq!(count(&db), 0);
    db.execute_batch("DROP TRIGGER fail_policy_commit; BEGIN IMMEDIATE")
        .unwrap();
    let mut accepted = Box::pin(store.set_chat_defaults(0, ChatDefaults::default()));
    // The first poll sends into the empty owned lane. Drop only the reply waiter,
    // while the external write lock prevents the accepted transaction completing.
    assert!(matches!(
        accepted
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    drop(accepted);
    db.execute_batch("COMMIT").unwrap();
    assert_eq!(store.runtime_policy().await.unwrap().revision, 1);
    store.close().await.unwrap();
    let reopened = ConfigurationStore::for_root(owner).await.unwrap();
    assert_eq!(reopened.runtime_policy().await.unwrap().revision, 1);
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn prediction_settings_survive_reopening_the_store() {
    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let settings = MessagePredictionSettings {
        enabled: true,
        ordinary_sessions_only: true,
        live_sample_percent: 75.5,
        catch_up_sample_percent: 0.5,
        prompt: Some("Suggest one concrete next step.".into()),
        fallback_model: Some(maka_agent_facts::configuration::ModelSelection {
            host_root_id: None,
            connection_id: "0194f3a8-7c1d-7a00-8b2e-111111111111".into(),
            model_id: "gpt-4.1-mini".into(),
            service_tier: None,
        }),
    };
    assert!(matches!(
        store
            .set_message_predictions(0, settings.clone())
            .await
            .unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    ));
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        reopened.runtime_policy().await.unwrap().policy.predictions,
        settings
    );

    let cleared = MessagePredictionSettings {
        fallback_model: None,
        ..settings
    };
    assert!(matches!(
        reopened
            .set_message_predictions(1, cleared.clone())
            .await
            .unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 2 }
    ));
    reopened.close().await.unwrap();

    let reopened_again = ConfigurationStore::for_root(owner).await.unwrap();
    assert_eq!(
        reopened_again
            .runtime_policy()
            .await
            .unwrap()
            .policy
            .predictions,
        cleared
    );
    reopened_again.close().await.unwrap();
}

#[tokio::test]
async fn automatic_memory_authority_orders_independent_connections_and_survives_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let reader = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let writer = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let initial = reader.memory_authority().await.unwrap();
    assert!(initial.enabled);
    let default_epoch = initial.epoch;
    drop(initial);

    let policy = |enabled, agent_read_enabled| MemoryPolicy {
        enabled,
        agent_read_enabled,
    };
    // Persisting the default enabled state must not spuriously bump memory_epoch.
    writer.set_memory(0, policy(true, true)).await.unwrap();
    let initial = reader.memory_authority().await.unwrap();
    assert!(initial.enabled);
    assert_eq!(initial.epoch, default_epoch);
    let initial_epoch = initial.epoch;
    let mut disable = Box::pin(writer.set_memory(1, policy(true, false)));
    assert!(
        disable
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(initial);
    disable.await.unwrap();
    let disabled = reader.memory_authority().await.unwrap();
    assert!(!disabled.enabled);
    assert_ne!(disabled.epoch, initial_epoch);
    let disabled_epoch = disabled.epoch;
    drop(disabled);

    writer.set_memory(2, policy(false, false)).await.unwrap();
    assert_eq!(
        reader.memory_authority().await.unwrap().epoch,
        disabled_epoch
    );
    writer.set_memory(3, policy(true, true)).await.unwrap();
    let epoch = reader.memory_authority().await.unwrap().epoch;
    assert_ne!(epoch, disabled_epoch);
    assert_ne!(epoch, initial_epoch);
    reader.close().await.unwrap();
    writer.close().await.unwrap();
    let reopened = ConfigurationStore::for_root(owner).await.unwrap();
    let current = reopened.memory_authority().await.unwrap();
    assert!(current.enabled);
    assert_eq!(epoch, current.epoch);
    drop(current);
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn decisions_policy_defaults_commits_and_migrates_legacy_documents() {
    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();

    let initial = store.runtime_policy().await.unwrap();
    assert_eq!(
        initial.policy.decisions,
        DecisionPolicy {
            recommend_tools: true,
            recommend_skills: true,
            computer_risk: false,
            dynamic_effort: false,
        }
    );

    let updated = DecisionPolicy {
        recommend_tools: false,
        recommend_skills: false,
        computer_risk: true,
        dynamic_effort: true,
    };
    assert!(matches!(
        store.set_decisions(99, updated).await.unwrap(),
        RuntimePolicyMutationResult::RevisionConflict {
            expected_revision: 99,
            actual_revision: 0,
        }
    ));
    assert_eq!(
        store.set_decisions(0, updated).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    );
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        reopened.runtime_policy().await.unwrap().policy.decisions,
        updated
    );
    reopened.close().await.unwrap();

    let db = database(&owner);
    db.execute(
        "UPDATE runtime_policy SET document = json_remove(document, '$.policy.decisions.computerRisk') WHERE singleton = 1",
        [],
    )
    .unwrap();
    db.execute("DELETE FROM _sqlx_migrations WHERE version = 15", [])
        .unwrap();
    drop(db);
    let upgraded = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        upgraded.runtime_policy().await.unwrap().policy.decisions,
        DecisionPolicy {
            computer_risk: false,
            ..updated
        }
    );
    upgraded.close().await.unwrap();

    let db = database(&owner);
    db.execute(
        "UPDATE runtime_policy SET document = json_remove(document, '$.policy.decisions.dynamicEffort') WHERE singleton = 1",
        [],
    )
    .unwrap();
    db.execute("DELETE FROM _sqlx_migrations WHERE version = 19", [])
        .unwrap();
    drop(db);
    let upgraded_effort = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        upgraded_effort
            .runtime_policy()
            .await
            .unwrap()
            .policy
            .decisions,
        DecisionPolicy {
            computer_risk: false,
            dynamic_effort: false,
            ..updated
        }
    );
    upgraded_effort.close().await.unwrap();

    let db = database(&owner);
    db.execute(
        "UPDATE runtime_policy SET document = json_remove(document, '$.policy.decisions') WHERE singleton = 1",
        [],
    )
    .unwrap();
    db.execute(
        "DELETE FROM _sqlx_migrations WHERE version IN (9, 15, 19)",
        [],
    )
    .unwrap();
    drop(db);

    let migrated = ConfigurationStore::for_root(owner).await.unwrap();
    assert_eq!(
        migrated.runtime_policy().await.unwrap().policy.decisions,
        DecisionPolicy {
            recommend_tools: true,
            recommend_skills: true,
            computer_risk: false,
            dynamic_effort: false,
        }
    );
}

#[tokio::test]
async fn prompt_templates_default_commit_validate_and_read_legacy_documents() {
    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();

    let initial = store.runtime_policy().await.unwrap();
    assert!(initial.policy.prompt_templates.is_empty());

    let templates = vec![
        maka_agent_facts::configuration::policy::PromptTemplate {
            id: "tpl-2".into(),
            name: "/Translate_ZH".into(),
            title: "  Translate  ".into(),
            content: "Translate into natural Simplified Chinese.".into(),
            updated_at: 200,
            pin_action: Some(
                maka_agent_facts::configuration::policy::PromptTemplatePinAction::Insert,
            ),
        },
        maka_agent_facts::configuration::policy::PromptTemplate {
            id: "tpl-3".into(),
            name: "daily-brief".into(),
            title: "Daily brief".into(),
            content: "Summarize today's progress.".into(),
            updated_at: 150,
            pin_action: Some(
                maka_agent_facts::configuration::policy::PromptTemplatePinAction::Send,
            ),
        },
        maka_agent_facts::configuration::policy::PromptTemplate {
            id: "tpl-1".into(),
            name: "review-pr".into(),
            title: "Code review".into(),
            content: "Review the diff carefully.".into(),
            updated_at: 100,
            pin_action: None,
        },
    ];

    assert!(matches!(
        store
            .set_prompt_templates(99, templates.clone())
            .await
            .unwrap(),
        RuntimePolicyMutationResult::RevisionConflict {
            expected_revision: 99,
            actual_revision: 0,
        }
    ));

    // Invalid slugs and duplicate slugs are rejected before committing.
    assert!(matches!(
        store
            .set_prompt_templates(
                0,
                vec![maka_agent_facts::configuration::policy::PromptTemplate {
                    id: "bad".into(),
                    name: "skill:review".into(),
                    title: String::new(),
                    content: "body".into(),
                    updated_at: 1,
                    pin_action: None,
                }]
            )
            .await,
        Err(maka_config::ConfigError::Invalid(_))
    ));
    assert_eq!(store.runtime_policy().await.unwrap().revision, 0);

    assert_eq!(
        store.set_prompt_templates(0, templates).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    );
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let saved = reopened
        .runtime_policy()
        .await
        .unwrap()
        .policy
        .prompt_templates;
    assert_eq!(saved.len(), 3);
    assert_eq!(saved[0].name, "daily-brief");
    assert_eq!(
        saved[0].pin_action,
        Some(maka_agent_facts::configuration::policy::PromptTemplatePinAction::Send)
    );
    assert_eq!(saved[1].name, "review-pr");
    assert_eq!(saved[1].pin_action, None);
    assert_eq!(saved[2].name, "translate_zh");
    assert_eq!(saved[2].title, "Translate");
    assert_eq!(
        saved[2].pin_action,
        Some(maka_agent_facts::configuration::policy::PromptTemplatePinAction::Insert)
    );

    // Clearing all templates omits $.policy.promptTemplates again.
    assert_eq!(
        reopened.set_prompt_templates(1, Vec::new()).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 2 }
    );
    reopened.close().await.unwrap();

    let db = database(&owner);
    let raw: String = db
        .query_row(
            "SELECT document FROM runtime_policy WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!raw.contains("promptTemplates"));
    drop(db);

    // Legacy SQLite documents containing templates without pinAction decode losslessly.
    let db = database(&owner);
    let mut legacy_doc = serde_json::to_value(RuntimePolicySnapshot {
        revision: 3,
        policy: RuntimePolicy::default(),
    })
    .unwrap();
    legacy_doc["policy"]["promptTemplates"] = serde_json::json!([{
        "id": "legacy-1",
        "name": "daily-summary",
        "title": "Daily summary",
        "content": "Summarize today's progress.",
        "updatedAt": 1_700_000_000_000u64,
    }]);
    db.execute(
        "UPDATE runtime_policy SET document = ?1 WHERE singleton = 1",
        [legacy_doc.to_string()],
    )
    .unwrap();
    drop(db);

    let after_legacy = ConfigurationStore::for_root(owner).await.unwrap();
    let loaded = after_legacy
        .runtime_policy()
        .await
        .unwrap()
        .policy
        .prompt_templates;
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "legacy-1");
    assert_eq!(loaded[0].name, "daily-summary");
    assert_eq!(loaded[0].pin_action, None);
}

#[tokio::test]
async fn image_generation_policy_defaults_commits_validates_and_reads_legacy_documents() {
    use maka_agent_facts::configuration::policy::ImageGenerationPolicy;

    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();

    let initial = store.runtime_policy().await.unwrap();
    assert_eq!(initial.policy.image_generation, ImageGenerationPolicy::Auto);

    assert!(matches!(
        store
            .set_image_generation(
                0,
                ImageGenerationPolicy::Target {
                    host_root_id: None,
                    connection_id: "  ".into(),
                    model_id: "gpt-image-2".into(),
                }
            )
            .await,
        Err(maka_config::ConfigError::Invalid(_))
    ));

    let target = ImageGenerationPolicy::Target {
        host_root_id: None,
        connection_id: "conn-magpie".into(),
        model_id: "codex/gpt-image-2".into(),
    };
    assert_eq!(
        store.set_image_generation(0, target.clone()).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    );
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        reopened
            .runtime_policy()
            .await
            .unwrap()
            .policy
            .image_generation,
        target
    );
    assert_eq!(
        reopened
            .set_image_generation(1, ImageGenerationPolicy::Auto)
            .await
            .unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 2 }
    );
    reopened.close().await.unwrap();

    let db = database(&owner);
    let raw: String = db
        .query_row(
            "SELECT document FROM runtime_policy WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(doc["policy"].get("imageGeneration").is_none());
}

#[tokio::test]
async fn storage_lifecycle_policy_defaults_commits_validates_and_omits_default_in_storage() {
    use maka_agent_facts::configuration::policy::StorageLifecyclePolicy;

    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();

    let initial = store.runtime_policy().await.unwrap();
    assert_eq!(
        initial.policy.storage_lifecycle,
        StorageLifecyclePolicy::default()
    );
    assert_eq!(
        initial.policy.storage_lifecycle.cold_archive_after_days,
        Some(14)
    );
    assert_eq!(
        initial
            .policy
            .storage_lifecycle
            .prune_stale_traces_after_days,
        Some(90)
    );

    // Reject out-of-range thresholds cleanly.
    assert!(matches!(
        store
            .set_storage_lifecycle(
                0,
                StorageLifecyclePolicy {
                    cold_archive_after_days: Some(0),
                    ..StorageLifecyclePolicy::default()
                }
            )
            .await,
        Err(maka_config::ConfigError::Invalid(_))
    ));
    assert!(matches!(
        store
            .set_storage_lifecycle(
                0,
                StorageLifecyclePolicy {
                    prune_stale_traces_after_days: Some(0),
                    ..StorageLifecyclePolicy::default()
                }
            )
            .await,
        Err(maka_config::ConfigError::Invalid(_))
    ));

    let custom = StorageLifecyclePolicy {
        cold_archive_after_days: Some(7),
        archive_explicitly_archived: true,
        prune_stale_traces_after_days: Some(30),
    };
    assert_eq!(
        store.set_storage_lifecycle(0, custom).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    );
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        reopened
            .runtime_policy()
            .await
            .unwrap()
            .policy
            .storage_lifecycle,
        custom
    );
    assert_eq!(
        reopened
            .set_storage_lifecycle(1, StorageLifecyclePolicy::default())
            .await
            .unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 2 }
    );
    reopened.close().await.unwrap();

    let db = database(&owner);
    let raw: String = db
        .query_row(
            "SELECT document FROM runtime_policy WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(doc["policy"].get("storageLifecycle").is_none());
}

#[tokio::test]
async fn baka_appearance_preserves_custom_images_across_reopen_and_rejects_partial_updates() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use image::{DynamicImage, Frame, ImageFormat, RgbaImage, codecs::gif::GifEncoder};
    use serde_json::json;
    use std::io::Cursor;

    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let still = |format: ImageFormat, width| {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(width, 1)
            .write_to(&mut bytes, format)
            .unwrap();
        format!(
            "data:{};base64,{}",
            format.to_mime_type(),
            STANDARD.encode(bytes.into_inner())
        )
    };
    let mut gif = Vec::new();
    GifEncoder::new(&mut gif)
        .encode_frames(
            [0, 255].map(|r| Frame::new(RgbaImage::from_pixel(2, 2, image::Rgba([r, 0, 0, 255])))),
        )
        .unwrap();
    let custom = json!({
        "showCapsuleAvatar": false,
        "avatar": {
            "kind": "custom",
            "defaultAsset": still(ImageFormat::Png, 1),
            "workingAsset": format!("data:image/gif;base64,{}", STANDARD.encode(&gif)),
            "waitingAsset": still(ImageFormat::Jpeg, 1),
            "errorAsset": still(ImageFormat::WebP, 1)
        }
    });
    let save = |value| store.set_baka_appearance(0, serde_json::from_value(value).unwrap());
    let mut oversized = gif.clone();
    oversized.resize(1024 * 1024 + 1, 0);
    for invalid in [
        "data:image/png;base64,iVBORw0KGgo=".to_owned(),
        "data:image/png;base64,%%%".to_owned(),
        still(ImageFormat::Png, 2049),
        still(ImageFormat::Png, 1).replace("image/png", "image/jpeg"),
        format!(
            "data:image/gif;base64,{}",
            STANDARD.encode(&gif[..gif.len() - 5])
        ),
        format!("data:image/gif;base64,{}", STANDARD.encode(oversized)),
    ] {
        let mut draft = custom.clone();
        draft["avatar"]["errorAsset"] = invalid.into();
        assert!(matches!(save(draft).await, Err(ConfigError::Invalid(_))));
    }
    assert_eq!(
        save(custom.clone()).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    );
    assert_eq!(
        store
            .set_baka_appearance(0, BakaAppearance::default())
            .await
            .unwrap(),
        RuntimePolicyMutationResult::RevisionConflict {
            expected_revision: 0,
            actual_revision: 1
        }
    );
    store
        .set_personalization(
            1,
            Personalization {
                display_name: "Ada".into(),
                avatar: Some(ProfileAvatar::Blue),
            },
        )
        .await
        .unwrap();
    store.close().await.unwrap();
    let reopened = ConfigurationStore::for_root(owner).await.unwrap();
    let (snapshot, appearance) = reopened.assistant_preferences().await.unwrap();
    assert_eq!(snapshot.revision, 2);
    assert_eq!(snapshot.policy.personalization.display_name, "Ada");
    assert_eq!(serde_json::to_value(appearance).unwrap(), custom);
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn baka_appearance_worker_pills_mode_persists_omits_default_and_reads_legacy_json() {
    use maka_agent_facts::configuration::policy::BakaWorkerPillsMode;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();

    let (_, initial) = store.assistant_preferences().await.unwrap();
    assert_eq!(initial.worker_pills_mode, BakaWorkerPillsMode::Off);
    assert!(
        serde_json::to_value(&initial)
            .unwrap()
            .get("workerPillsMode")
            .is_none()
    );

    let mut next = initial.clone();
    next.worker_pills_mode = BakaWorkerPillsMode::WhenSidebarClosed;
    assert_eq!(
        store.set_baka_appearance(0, next.clone()).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    );
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let (snapshot, loaded) = reopened.assistant_preferences().await.unwrap();
    assert_eq!(snapshot.revision, 1);
    assert_eq!(
        loaded.worker_pills_mode,
        BakaWorkerPillsMode::WhenSidebarClosed
    );

    let mut always = loaded.clone();
    always.worker_pills_mode = BakaWorkerPillsMode::Always;
    assert_eq!(
        store_set(&reopened, 1, always).await,
        RuntimePolicyMutationResult::Committed { revision: 2 }
    );
    let (_, loaded_always) = reopened.assistant_preferences().await.unwrap();
    assert_eq!(loaded_always.worker_pills_mode, BakaWorkerPillsMode::Always);

    let mut reset = loaded_always;
    reset.worker_pills_mode = BakaWorkerPillsMode::Off;
    assert_eq!(
        store_set(&reopened, 2, reset).await,
        RuntimePolicyMutationResult::Committed { revision: 3 }
    );
    let (_, loaded_off) = reopened.assistant_preferences().await.unwrap();
    assert_eq!(loaded_off.worker_pills_mode, BakaWorkerPillsMode::Off);
    assert!(
        serde_json::to_value(&loaded_off)
            .unwrap()
            .get("workerPillsMode")
            .is_none()
    );

    let legacy: BakaAppearance = serde_json::from_value(json!({
        "showCapsuleAvatar": true,
        "avatar": { "kind": "preset", "shape": "classic", "color": "sky" }
    }))
    .unwrap();
    assert_eq!(legacy.worker_pills_mode, BakaWorkerPillsMode::Off);

    reopened.shutdown().await.unwrap();
}

async fn store_set(
    store: &ConfigurationStore,
    revision: u64,
    value: BakaAppearance,
) -> RuntimePolicyMutationResult {
    store.set_baka_appearance(revision, value).await.unwrap()
}

#[tokio::test]
async fn baka_choice_auto_expire_policy_defaults_commits_and_omits_default_in_storage() {
    use maka_agent_facts::configuration::policy::BakaChoiceAutoExpire;

    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();

    let initial = store.runtime_policy().await.unwrap();
    assert_eq!(
        initial.policy.baka_choice_auto_expire,
        BakaChoiceAutoExpire::Off
    );

    for (rev, value) in [
        (0, BakaChoiceAutoExpire::After24h),
        (1, BakaChoiceAutoExpire::After3d),
        (2, BakaChoiceAutoExpire::After7d),
    ] {
        assert_eq!(
            store.set_baka_choice_auto_expire(rev, value).await.unwrap(),
            RuntimePolicyMutationResult::Committed { revision: rev + 1 }
        );
        assert_eq!(
            store
                .runtime_policy()
                .await
                .unwrap()
                .policy
                .baka_choice_auto_expire,
            value
        );
    }
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        reopened
            .runtime_policy()
            .await
            .unwrap()
            .policy
            .baka_choice_auto_expire,
        BakaChoiceAutoExpire::After7d
    );
    assert_eq!(
        reopened
            .set_baka_choice_auto_expire(3, BakaChoiceAutoExpire::Off)
            .await
            .unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 4 }
    );
    reopened.close().await.unwrap();

    let db = database(&owner);
    let raw: String = db
        .query_row(
            "SELECT document FROM runtime_policy WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(doc["policy"].get("bakaChoiceAutoExpire").is_none());
}

#[tokio::test]
async fn dictation_policy_upgrade_compat_round_trip_and_omits_default_in_storage() {
    use maka_agent_facts::configuration::policy::{
        DictationPolicy, DictationPolishPolicy, DictationProtocol, DictationTarget,
    };

    let temp = tempfile::tempdir().unwrap();
    let owner = root(temp.path());
    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();

    // Seed a legacy pre-dictation runtime_policy row without any "dictation" field
    // and verify cold reopen decodes canonically with DictationPolicy::default().
    let initial = store.runtime_policy().await.unwrap();
    assert_eq!(initial.policy.dictation, DictationPolicy::default());
    assert_eq!(
        store
            .set_memory(
                0,
                MemoryPolicy {
                    enabled: true,
                    agent_read_enabled: false,
                },
            )
            .await
            .unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 1 }
    );
    store.close().await.unwrap();

    {
        let db = database(&owner);
        let legacy_raw: String = db
            .query_row(
                "SELECT document FROM runtime_policy WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let legacy_doc: serde_json::Value = serde_json::from_str(&legacy_raw).unwrap();
        assert!(legacy_doc["policy"].get("dictation").is_none());
    }

    let store = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        store.runtime_policy().await.unwrap().policy.dictation,
        DictationPolicy::default()
    );

    assert!(matches!(
        store
            .set_dictation(
                1,
                DictationPolicy {
                    target: Some(DictationTarget::Connection {
                        connection_id: "  ".into(),
                        protocol: DictationProtocol::OpenaiAudioTranscriptions,
                        model: Some("whisper-1".into()),
                    }),
                    allow_loopback: false,
                    language: None,
                    prompt: None,
                    polish: DictationPolishPolicy::default(),
                }
            )
            .await,
        Err(maka_config::ConfigError::Invalid(_))
    ));
    assert!(matches!(
        store
            .set_dictation(
                1,
                DictationPolicy {
                    target: None,
                    allow_loopback: false,
                    language: Some("en\x00".into()),
                    prompt: None,
                    polish: DictationPolishPolicy::default(),
                }
            )
            .await,
        Err(maka_config::ConfigError::Invalid(_))
    ));

    let custom = DictationPolicy {
        target: Some(DictationTarget::Connection {
            connection_id: "  conn-openai  ".into(),
            protocol: DictationProtocol::OpenaiAudioTranscriptions,
            model: Some("  gpt-4o-mini-transcribe  ".into()),
        }),
        allow_loopback: true,
        language: Some("  zh  ".into()),
        prompt: Some("  Maka, RFC 8174  ".into()),
        polish: DictationPolishPolicy {
            enabled: true,
            connection_id: Some("  conn-fast  ".into()),
            model_id: Some("  gpt-4o-mini  ".into()),
            dictionary_terms: vec![
                "  Maka  ".into(),
                "".into(),
                "Qwen3-ASR".into(),
                "Maka".into(),
            ],
        },
    };
    assert_eq!(
        store.set_dictation(1, custom).await.unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 2 }
    );
    store.close().await.unwrap();

    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    assert_eq!(
        reopened.runtime_policy().await.unwrap().policy.dictation,
        DictationPolicy {
            target: Some(DictationTarget::Connection {
                connection_id: "conn-openai".into(),
                protocol: DictationProtocol::OpenaiAudioTranscriptions,
                model: Some("gpt-4o-mini-transcribe".into()),
            }),
            allow_loopback: true,
            language: Some("zh".into()),
            prompt: Some("Maka, RFC 8174".into()),
            polish: DictationPolishPolicy {
                enabled: true,
                connection_id: Some("conn-fast".into()),
                model_id: Some("gpt-4o-mini".into()),
                dictionary_terms: vec!["Maka".into(), "Qwen3-ASR".into()],
            },
        }
    );
    reopened.close().await.unwrap();

    // Legacy dictation row that predates the polish field must decode cleanly with polish disabled.
    {
        let db = database(&owner);
        db.execute(
            "UPDATE runtime_policy SET document = json_remove(document, '$.policy.dictation.polish') WHERE singleton = 1",
            [],
        )
        .unwrap();
    }
    let reopened = ConfigurationStore::for_root(owner.clone()).await.unwrap();
    let legacy_dictation = reopened.runtime_policy().await.unwrap().policy.dictation;
    assert_eq!(legacy_dictation.polish, DictationPolishPolicy::default());
    assert!(!legacy_dictation.polish.enabled);
    assert_eq!(legacy_dictation.language.as_deref(), Some("zh"));

    assert_eq!(
        reopened
            .set_dictation(2, DictationPolicy::default())
            .await
            .unwrap(),
        RuntimePolicyMutationResult::Committed { revision: 3 }
    );
    reopened.close().await.unwrap();

    let db = database(&owner);
    let raw: String = db
        .query_row(
            "SELECT document FROM runtime_policy WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(doc["policy"].get("dictation").is_none());
}

#[tokio::test]
async fn configuration_stores_share_root_connection_and_isolate_handle_shutdown() {
    use maka_event_log::root::RootNamespaces;
    use std::sync::Arc;

    let temp = tempfile::tempdir().unwrap();
    let root_dir = temp.path().join("root");
    let namespaces = RootNamespaces {
        ownership: temp.path().join("owners"),
        control: temp.path().join("control"),
    };
    let owner = Arc::new(RootOwner::create(&root_dir, &namespaces).unwrap());

    let mut opens = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let owner = Arc::clone(&owner);
        opens.spawn(async move { ConfigurationStore::for_root(owner).await.unwrap() });
    }
    let mut handles = Vec::with_capacity(8);
    while let Some(opened) = opens.join_next().await {
        handles.push(opened.unwrap());
    }

    let first = handles.remove(0);
    let second = handles.remove(0);
    assert_eq!(first.change_revision(), 0);
    assert_eq!(second.change_revision(), 0);

    first
        .set_memory(
            0,
            MemoryPolicy {
                enabled: true,
                agent_read_enabled: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(first.change_revision(), 1);
    assert_eq!(second.change_revision(), 1);

    // Shutting down one logical handle revokes only that handle; siblings stay usable.
    first.shutdown().await.unwrap();
    first.shutdown().await.unwrap();
    assert!(matches!(
        first.runtime_policy().await,
        Err(ConfigError::Store(
            maka_event_log::StoreError::ConnectionClosed
        ))
    ));
    assert!(second.runtime_policy().await.unwrap().policy.memory.enabled);

    second
        .set_memory(
            1,
            MemoryPolicy {
                enabled: false,
                agent_read_enabled: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(second.change_revision(), 2);

    // Shutting down all remaining handles physically closes SQLite so reopen works cleanly.
    second.close().await.unwrap();
    for handle in handles {
        handle.close().await.unwrap();
    }

    // Reopen on the same RootOwner and drop without explicit shutdown; dropping owner must
    // release the durable root lock without a reference cycle.
    let reopened = ConfigurationStore::for_root(Arc::clone(&owner))
        .await
        .unwrap();
    assert!(
        !reopened
            .runtime_policy()
            .await
            .unwrap()
            .policy
            .memory
            .enabled
    );
    drop(reopened);
    drop(owner);

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match RootOwner::open(&root_dir, &namespaces) {
            Ok(fresh_owner) => {
                let fresh = ConfigurationStore::for_root(Arc::new(fresh_owner))
                    .await
                    .unwrap();
                assert!(!fresh.runtime_policy().await.unwrap().policy.memory.enabled);
                fresh.close().await.unwrap();
                break;
            }
            Err(_) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            Err(error) => panic!("RootOwner lock remained held after all stores dropped: {error}"),
        }
    }
}
