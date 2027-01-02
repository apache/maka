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

use maka_agent_facts::durable::{RunOwner, UnixMillis};
use maka_agent_state::{MIGRATIONS, room::RoomStore};
use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{ROOT_DATABASE, RootNamespaces, RootOwner},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn upgrade_renames_only_active_default_bot_titles_in_sessions_and_rooms()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let mut migrations: Vec<_> = ROOT_MIGRATIONS.iter().chain(MIGRATIONS).copied().collect();
    migrations.sort_by_key(|m| m.version);
    let old = RootStore::open(
        owner.clone(),
        &migrations[..migrations.partition_point(|m| m.version < 104)],
    )
    .await?;
    let cases = [
        ("plain", "bot", Some("Bot"), "Baka", 2),
        ("a_one", "a_bot", Some("Maka Bot"), "Baka", 2),
        ("b_two", "b_bot", Some(""), "Baka", 2),
        ("c_three", "c_bot", None, "Baka", 2),
        ("d_four", "d_bot", Some("Jarvis"), "Jarvis", 1),
        ("ordinary", "other_bot", Some("Bot"), "Bot", 1),
        ("restored", "former/restored", Some("Bot"), "Bot", 1),
        ("z_old", "z_bot", Some("Bot"), "Bot", 2),
        (
            "former",
            "former/former",
            Some("Bot · 12-12 23:40"),
            "Bot · 12-12 23:40",
            2,
        ),
    ];
    let run_owner: RunOwner = serde_json::from_value(json!({
        "deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]
    }))?;
    for (id, _, title, _, _) in cases {
        old.create_session(id, id, &json!({"title": title, "labels": ["keep"]}), 1)
            .await?;
    }
    old.create_session("room", "room", &json!({"title": "Room"}), 1)
        .await?;
    for id in ["former", "z_old"] {
        old.set_session_archived::<Value>(id, true, 3).await?;
    }
    old.shutdown().await?;
    drop(old);

    let revisions = |c: &Connection| {
        c.query_row(
            "SELECT s.revision, a.revision
             FROM session_catalog_revision s, agent_catalog_revision a",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
    };
    let before = {
        let c = Connection::open(&db)?;
        let owner = serde_json::to_string(&run_owner)?;
        c.execute(
            "INSERT INTO agent_rooms(owner,session) VALUES(?,'room')",
            [&owner],
        )?;
        c.execute(
            "INSERT INTO agent_joined_remote_rooms(join_id,membership_id,invite_id,home_root_id,home_peer_id,
             room_id,room_title,home_name,mode,routes_json,local_session_id,human_display_name,state,joined_at,updated_at)
             VALUES('join','membership','invite','root','peer','remote','Remote','Home','collaborate','{}','plain','Ada','active',1,1)",
            [],
        )?;
        for (id, key, ..) in cases {
            c.execute("INSERT INTO agent_room_members(owner,session,member_session,added_at) VALUES(?,'room',?,2)",params![owner,id])?;
            c.execute(
                "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
                 VALUES ('maka.bot', 'profile', ?1, 1, json_object('sessionId', ?2))",
                params![key, id],
            )?;
        }
        revisions(&c)?
    };

    let root = RootStore::open(owner, &migrations).await?;
    let guest = root
        .data_writer()?
        .query(maka_agent_state::room::guest::Joined("membership".into()))
        .await?
        .unwrap();
    assert_eq!(guest.local_session_id.as_deref(), Some("plain"));
    let rooms = RoomStore::new(root.data_writer()?, run_owner);
    assert_eq!(
        rooms.core("room").await?.layout,
        maka_room_runtime::RoomLayout::chat()
    );
    let members = rooms.state("room").await?.members;
    for (id, _, _, expected, revision) in cases {
        let session = root.get_session::<Value>(id).await?.unwrap();
        assert_eq!(
            session.configuration,
            json!({"title": expected, "labels": ["keep"]}),
            "{id}"
        );
        assert_eq!(session.revision, revision, "{id}");
        assert_eq!(session.archived, matches!(id, "former" | "z_old"));
        let member = members.iter().find(|m| m.session_id == id).unwrap();
        assert_eq!(member.title, expected, "{id}");
    }
    assert_eq!(
        revisions(&Connection::open(&db)?)?,
        (before.0 + 1, before.1 + 1)
    );
    root.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn upgrade_v121_restores_scheduled_baka_workers_and_clears_retired_archive_reports()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let mut migrations: Vec<_> = ROOT_MIGRATIONS.iter().chain(MIGRATIONS).copied().collect();
    migrations.sort_by_key(|m| m.version);
    let old = RootStore::open(
        owner.clone(),
        &migrations[..migrations.partition_point(|m| m.version < 121)],
    )
    .await?;

    let run_owner: RunOwner = serde_json::from_value(json!({
        "deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]
    }))?;
    let owner_json = serde_json::to_string(&run_owner)?;

    for (id, parent) in [
        ("baka_live", None),
        ("baka_former", None),
        ("room_shared", None),
        ("w_v118_active", Some("baka_live")),
        ("w_v120_active", Some("baka_live")),
        ("w_pending_paused", Some("baka_live")),
        ("w_detached_manual", Some("baka_live")),
        ("w_detached_same_ts", Some("baka_live")),
        ("w_paused_only", Some("baka_live")),
        ("w_no_task", Some("baka_live")),
        ("w_removing", Some("baka_live")),
        ("w_former_baka", Some("baka_former")),
        ("ordinary_active", None),
        ("w_remote_v120_active", None),
        ("w_remote_adopted_active", None),
        ("w_remote_manual_active", None),
    ] {
        let cfg = match parent {
            Some(p) => json!({ "title": id, "parentSessionId": p }),
            None => json!({ "title": id }),
        };
        old.create_session(id, id, &cfg, 1).await?;
    }

    // Sessions archived through SessionAction::Archive (updated_at > created_at).
    for id in [
        "baka_former",
        "w_v120_active",
        "w_pending_paused",
        "w_detached_manual",
        "w_paused_only",
        "w_no_task",
        "w_removing",
        "w_former_baka",
        "ordinary_active",
        "w_remote_v120_active",
        "w_remote_adopted_active",
        "w_remote_manual_active",
    ] {
        old.set_session_archived::<Value>(id, true, 2).await?;
    }
    old.shutdown().await?;
    drop(old);

    let revisions = |c: &Connection| {
        c.query_row(
            "SELECT s.revision, a.revision, r.revision
             FROM session_catalog_revision s, agent_catalog_revision a, agent_rooms r
             WHERE r.session = 'room_shared'",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
    };
    let local_root_id = "1".repeat(64);
    let remote_mgr_archived = "a".repeat(64);
    let archiving_op_id = Uuid::new_v4().to_string();
    let archiving_binding_id = Uuid::new_v4();
    let archiving_run_id = maka_agent_facts::durable::RunId::new();

    let before = {
        let c = Connection::open(&db)?;
        // Simulate migration 0118 archival (archived=1, updated_at unchanged = created_at, no retirement row).
        c.execute(
            "UPDATE session_control SET archived = 1, revision = revision + 1
             WHERE id IN ('w_v118_active', 'w_detached_same_ts')",
            [],
        )?;
        // Record a user detach operation for w_detached_same_ts even when archived at same timestamp.
        c.execute(
            "INSERT INTO application_operation_contracts(digest, contract_json) VALUES ('digest', '{}')",
            [],
        )?;
        c.execute(
            r#"INSERT INTO application_operations(
                   deployment, namespace, operation, source_revision,
                   request_json, request_encoding, outcome_json, cleanup_json, contract_digest
               ) VALUES (?1, ?2, ?3, 1, ?4, 0, '{"kind":"returned","result_version":1}', '{"kind":"confirmed"}', 'digest')"#,
            params![
                run_owner.deployment.to_string(),
                serde_json::to_string(&run_owner.namespace)?,
                Uuid::new_v4().to_string(),
                json!({
                    "method": "changeBakaWorkItem",
                    "source": { "stateDomain": local_root_id },
                    "input": { "kind": "detach", "sessionId": "w_detached_same_ts" }
                })
                .to_string(),
            ],
        )?;
        c.execute(
            "INSERT INTO agent_rooms(owner, session) VALUES(?1, 'room_shared')",
            [&owner_json],
        )?;
        c.execute(
            "INSERT INTO agent_room_members(owner, session, member_session, added_at)
             VALUES(?1, 'room_shared', 'w_v118_active', 2)",
            [&owner_json],
        )?;
        // Register live Baka and former Baka.
        c.execute(
            "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
             VALUES ('maka.baka', 'profile', 'baka', 1, json_object('sessionId', 'baka_live'))",
            [],
        )?;
        c.execute(
            "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
             VALUES ('maka.baka', 'profile', 'former/baka_former', 1, json_object('sessionId', 'baka_former'))",
            [],
        )?;
        // Simulate completed archive tombstones written by #8984 SessionAction::Archive
        // and an in-progress removal tombstone for w_removing.
        c.execute(
            "INSERT INTO session_retirements(session_id, remove_session, completed)
             VALUES ('w_v120_active', 0, 1), ('w_remote_v120_active', 0, 1), ('w_removing', 1, 0)",
            [],
        )?;
        // Watches & cursors: w_v120_active, w_pending_paused, and w_no_task have report='archived'.
        for (key, value) in [
            (
                "watch/w_v120_active".to_owned(),
                json!({"mode":"delegated","adopted":false,"report":"archived"}),
            ),
            (
                "watch/w_pending_paused".to_owned(),
                json!({"mode":"delegated","adopted":false,"report":"archived"}),
            ),
            (
                "watch/w_no_task".to_owned(),
                json!({"mode":"delegated","adopted":false,"report":"archived"}),
            ),
            (
                format!("cursor/maka://root/{local_root_id}/session/w_no_task"),
                json!({"mode":"delegated","queueRevision":0,"finished":null,"item":null}),
            ),
            (
                "watch/maka://root/remote/session/w_remote".to_owned(),
                json!({"mode":"delegated","adopted":false,"report":{"archiving":archiving_op_id}}),
            ),
        ] {
            c.execute(
                "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
                 VALUES ('maka.baka', 'profile', ?1, 1, ?2)",
                params![key, value.to_string()],
            )?;
        }
        // Cross-root watches under the SAME manager source_root:
        // - w_remote_v120_active: native + exact per-worker WorkBinding::Archive operation + inbox receipt
        // - w_remote_adopted_active: adopted under same source_root
        // - w_remote_manual_active: native under SAME source_root, manually archived (no per-worker archive op)
        let binding_v120 = Uuid::new_v4().to_string();
        let binding_adopted = Uuid::new_v4().to_string();
        let binding_manual = Uuid::new_v4().to_string();
        for (session, binding_id, adopted) in [
            ("w_remote_v120_active", &binding_v120, false),
            ("w_remote_adopted_active", &binding_adopted, true),
            ("w_remote_manual_active", &binding_manual, false),
        ] {
            c.execute(
                "INSERT INTO agent_cross_root_watches(owner, session, message, route_json)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    &owner_json,
                    session,
                    format!("work/{remote_mgr_archived}/baka_remote"),
                    json!({
                        "root": remote_mgr_archived,
                        "manager": "baka_remote",
                        "bindingId": binding_id,
                        "adopted": adopted,
                        "version": 2,
                        "queueRevision": 0,
                        "snapshotDigest": "d",
                        "finished": null
                    })
                    .to_string(),
                ],
            )?;
        }
        let remote_archive_op_id = Uuid::new_v4().to_string();
        c.execute(
            r#"INSERT INTO agent_cross_root_inbox(source_root, op_id, digest, receipt_json, input_json)
               VALUES (?1, ?2, 'dig', '{"Ok":null}', NULL)"#,
            params![&remote_mgr_archived, &remote_archive_op_id],
        )?;
        c.execute(
            r#"INSERT INTO application_operations(
                   deployment, namespace, operation, source_revision,
                   request_json, request_encoding, outcome_json, cleanup_json, contract_digest
               ) VALUES (?1, ?2, ?3, 1, ?4, 0, '{"kind":"returned","result_version":1}', '{"kind":"confirmed"}', 'digest')"#,
            params![
                run_owner.deployment.to_string(),
                serde_json::to_string(&run_owner.namespace)?,
                Uuid::new_v4().to_string(),
                json!({
                    "method": "deliverRootOperation",
                    "source": { "stateDomain": local_root_id },
                    "input": {
                        "requestDigest": "dig",
                        "operation": {
                            "opId": remote_archive_op_id,
                            "sourceRoot": remote_mgr_archived,
                            "targetRoot": local_root_id,
                            "hopCount": 0,
                            "action": {
                                "kind": "work_binding",
                                "managerSessionId": "baka_remote",
                                "workerSessionId": "w_remote_v120_active",
                                "binding": {
                                    "kind": "archive",
                                    "bindingId": binding_v120,
                                    "run": maka_agent_facts::durable::RunId::new()
                                }
                            }
                        }
                    }
                })
                .to_string(),
            ],
        )?;
        // Scheduled tasks across all cases.
        let task_plan = |session: &str, status: &str, pending: Option<&str>| {
            let pending_val = pending.map(|p| {
                json!({
                    "id": "fire-1",
                    "effect": { "kind": "session", "target": { "sessionId": p } }
                })
            });
            json!({
                "task": {
                    "id": format!("task-{session}"),
                    "status": status,
                    "effect": { "kind": "session", "target": { "sessionId": session } }
                },
                "pending": pending_val
            })
        };
        for (key, val) in [
            ("task:t1", task_plan("w_v118_active", "active", None)),
            ("task:t2", task_plan("w_v120_active", "active", None)),
            (
                "task:t3",
                task_plan("w_pending_paused", "paused", Some("w_pending_paused")),
            ),
            ("task:t4", task_plan("w_paused_only", "paused", None)),
            ("task:t5", task_plan("w_removing", "active", None)),
            ("task:t6", task_plan("w_former_baka", "active", None)),
            ("task:t7", task_plan("ordinary_active", "active", None)),
            ("task:t8", task_plan("w_detached_manual", "active", None)),
            ("task:t9", task_plan("w_detached_same_ts", "active", None)),
            (
                "task:t10",
                task_plan("w_remote_v120_active", "active", None),
            ),
            (
                "task:t11",
                task_plan("w_remote_adopted_active", "active", None),
            ),
            (
                "task:t12",
                task_plan("w_remote_manual_active", "active", None),
            ),
        ] {
            c.execute(
                "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
                 VALUES ('maka.agent.scheduler', 'profile', ?1, 1, ?2)",
                params![key, val.to_string()],
            )?;
        }
        // Outbox entries:
        // - archiving_op_id: live pending archive matching w_remote's Archiving watch -> rewritten to MarkRead
        // - op-archive-stale: stale archive with no matching Archiving watch -> deleted
        // - op-unbind: unrelated unbind -> preserved
        c.execute(
            "INSERT INTO agent_cross_root_outbox(owner, op_id, target_root, request_json, next_attempt)
             VALUES (?1, ?2, 'root-b', ?3, 0),
                    (?1, 'op-archive-stale', 'root-b', ?4, 0),
                    (?1, 'op-unbind', 'root-b', ?5, 0)",
            params![
                &owner_json,
                &archiving_op_id,
                json!({
                    "requestDigest": "old",
                    "operation": {
                        "opId": archiving_op_id,
                        "sourceRoot": local_root_id,
                        "targetRoot": "root-b",
                        "hopCount": 0,
                        "action": {
                            "kind": "work_binding",
                            "managerSessionId": "baka_live",
                            "workerSessionId": "w_remote",
                            "binding": {
                                "kind": "archive",
                                "bindingId": archiving_binding_id,
                                "run": archiving_run_id
                            }
                        }
                    }
                })
                .to_string(),
                json!({"operation":{"action":{"kind":"work_binding","binding":{"kind":"archive"}}}}).to_string(),
                json!({"operation":{"action":{"kind":"work_binding","binding":{"kind":"unbind"}}}}).to_string(),
            ],
        )?;
        revisions(&c)?
    };

    let root = RootStore::open(owner, &migrations).await?;

    // Restored: local v118, local #8984, pending-fire, and cross-root #8984 scheduled workers.
    for id in [
        "w_v118_active",
        "w_v120_active",
        "w_pending_paused",
        "w_remote_v120_active",
    ] {
        let session = root.get_session::<Value>(id).await?.unwrap();
        assert!(!session.archived, "{id} should be restored");
    }
    // Untouched: user-archived detached workers, paused-only, no-task, former-baka,
    // ordinary user-archived sessions, adopted remote, and manually archived remote stay archived.
    for id in [
        "w_detached_manual",
        "w_detached_same_ts",
        "w_paused_only",
        "w_no_task",
        "w_former_baka",
        "ordinary_active",
        "baka_former",
        "w_remote_adopted_active",
        "w_remote_manual_active",
    ] {
        let session = root.get_session::<Value>(id).await?.unwrap();
        assert!(session.archived, "{id} must remain archived");
    }

    let c = Connection::open(&db)?;
    let removing_archived: i64 = c.query_row(
        "SELECT archived FROM session_control WHERE id = 'w_removing'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(removing_archived, 1, "w_removing must remain archived");
    // Completed archive tombstones were cleared for restored local & remote workers, while w_removing stays intact.
    let remaining_retirements: Vec<String> = c
        .prepare("SELECT session_id FROM session_retirements ORDER BY session_id")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    assert_eq!(remaining_retirements, vec!["w_removing".to_owned()]);

    // Retired report states normalized to 'idle', and historical standalone archived Done item materialized.
    for key in [
        "watch/w_v120_active",
        "watch/w_pending_paused",
        "watch/w_no_task",
        "watch/maka://root/remote/session/w_remote",
    ] {
        let report: String = c.query_row(
            "SELECT value_json ->> 'report' FROM plugin_data
             WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = ?1",
            [key],
            |r| r.get(0),
        )?;
        assert_eq!(report, "idle", "{key}");
    }
    let expected_item_id = format!("maka://root/{local_root_id}/session/w_no_task");
    let no_task_work_item_id: Option<String> = c.query_row(
        "SELECT value_json ->> 'workItemId' FROM plugin_data
         WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = 'watch/w_no_task'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(
        no_task_work_item_id.as_deref(),
        Some(expected_item_id.as_str())
    );
    let materialized: Value = serde_json::from_str(&c.query_row::<String, _, _>(
        "SELECT value_json FROM plugin_data
         WHERE package_id = 'maka.baka' AND scope_id = 'profile' AND key = ?1",
        [format!("work_item/{expected_item_id}")],
        |r| r.get(0),
    )?)?;
    assert_eq!(materialized["id"], expected_item_id);
    assert_eq!(materialized["mode"], "delegated");
    assert_eq!(
        materialized["members"],
        json!([{"rootId": local_root_id, "sessionId": "w_no_task"}])
    );

    // Active pending remote archive rewritten to MarkRead, stale archive dropped, unbind preserved.
    let outbox_rows: Vec<(String, String)> = c
        .prepare("SELECT op_id, request_json FROM agent_cross_root_outbox ORDER BY op_id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    assert_eq!(outbox_rows.len(), 2, "{outbox_rows:?}");
    assert!(outbox_rows.iter().any(|(id, _)| id == "op-unbind"));
    let (mark_read_op_id, mark_read_json) = outbox_rows
        .iter()
        .find(|(id, _)| id != "op-unbind")
        .expect("rewritten mark_read outbox entry");
    assert_ne!(mark_read_op_id, &archiving_op_id);
    let mark_read_req: Value = serde_json::from_str(mark_read_json)?;
    assert_eq!(mark_read_req["operation"]["opId"], *mark_read_op_id);
    assert_eq!(
        mark_read_req["operation"]["action"]["binding"]["kind"],
        "mark_read"
    );
    assert_eq!(
        mark_read_req["operation"]["action"]["binding"]["bindingId"],
        archiving_binding_id.to_string()
    );
    assert_eq!(
        mark_read_req["operation"]["action"]["binding"]["run"],
        json!(archiving_run_id)
    );
    assert!(
        mark_read_req["requestDigest"]
            .as_str()
            .is_some_and(|d| d.starts_with("sha256:") && d.len() == 71)
    );

    // Catalog and room revisions bumped.
    assert_eq!(revisions(&c)?, (before.0 + 1, before.1 + 1, before.2 + 1));

    root.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn upgrade_v124_records_the_schedule_that_opened_each_check()
-> Result<(), Box<dyn std::error::Error>> {
    use sha2::{Digest, Sha256};
    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let mut migrations: Vec<_> = ROOT_MIGRATIONS.iter().chain(MIGRATIONS).copied().collect();
    migrations.sort_by_key(|m| m.version);
    let old = RootStore::open(
        owner.clone(),
        &migrations[..migrations.partition_point(|m| m.version < 124)],
    )
    .await?;
    let request = |fire: &str| hex::encode(Sha256::digest(fire.as_bytes()));
    let session = |fire: &str| format!("ma_a_{}", &request(fire)[..32]);
    let (queued, failed, starting) = (session("queued"), session("failed"), session("starting"));
    let worker = session("not a firing");
    old.create_session("ma_a_baka", "baka", &json!({"title": "Baka"}), 1)
        .await?;
    for id in [&queued, &failed, &starting, &worker] {
        let configuration = json!({"title": "Check", "parentSessionId": "ma_a_baka"});
        old.create_session(id, id, &configuration, 1).await?;
    }
    old.shutdown().await?;
    drop(old);

    let revision = |c: &Connection| {
        c.query_row("SELECT revision FROM session_catalog_revision", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let before = {
        let c = Connection::open(&db)?;
        // The schedule also woke the worker later. That does not make it a check.
        for (id, request) in [(&queued, request("queued")), (&worker, request("wake"))] {
            c.execute(
                "INSERT INTO agent_queue_items(session,request,message,owner,position,lane,state,entry_json)
                 VALUES(?1,?2,?2,'{}',1,'next_turn','delivered',?3)",
                params![
                    id,
                    request,
                    json!({"request":{"spec":{"trigger":{"kind":"schedule","schedule_id":"task-queued"}}}})
                        .to_string()
                ],
            )?;
        }
        for (key, plan) in [
            (
                "ma_a_task:task-failed",
                json!({"task":{"id":"task-failed","runs":[{"id":"failed","outcome":"blocked"}]},"pending":null}),
            ),
            (
                "ma_a_task:task-starting",
                json!({"task":{"id":"task-starting","runs":[]},"pending":{"id":"starting"}}),
            ),
        ] {
            c.execute(
                "INSERT INTO plugin_data(package_id, scope_id, key, revision, value_json)
                 VALUES ('maka.agent.scheduler', 'profile', ?1, 1, ?2)",
                params![key, plan.to_string()],
            )?;
        }
        revision(&c)?
    };

    let root = RootStore::open(owner, &migrations).await?;
    let c = Connection::open(&db)?;
    for (id, schedule) in [
        (queued.as_str(), Some("task-queued")),
        (&failed, Some("task-failed")),
        (&starting, Some("task-starting")),
        (&worker, None),
        ("ma_a_baka", None),
    ] {
        let recorded: Option<String> = c.query_row(
            "SELECT configuration ->> '$.scheduleId' FROM session_control WHERE id = ?1",
            [id],
            |r| r.get(0),
        )?;
        assert_eq!(recorded.as_deref(), schedule, "{id}");
    }
    assert!(revision(&c)? > before);
    root.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn checks_of_one_plan_share_a_room_seat_before_and_after_the_upgrade()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let mut migrations: Vec<_> = ROOT_MIGRATIONS.iter().chain(MIGRATIONS).copied().collect();
    migrations.sort_by_key(|m| m.version);
    let old = RootStore::open(
        owner.clone(),
        &migrations[..migrations.partition_point(|m| m.version < 128)],
    )
    .await?;
    let run_owner: RunOwner = serde_json::from_value(json!({
        "deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]
    }))?;
    let check = |n: u32| format!("maka_{n:032x}");
    for n in 1..=7 {
        let configuration = json!({"title": "Patrol", "scheduleId": "task-1"});
        old.create_session(&check(n), &check(n), &configuration, n.into())
            .await?;
    }
    for id in ["room", "worker"] {
        old.create_session(id, id, &json!({"title": id}), 1).await?;
    }
    old.set_session_archived::<serde_json::Value>(&check(4), true, 20)
        .await?;
    old.shutdown().await?;
    drop(old);
    {
        let c = Connection::open(&db)?;
        let owner = serde_json::to_string(&run_owner)?;
        c.execute(
            "INSERT INTO agent_rooms(owner,session,default_responder) VALUES(?,'room',?)",
            params![owner, check(1)],
        )?;
        let layout = maka_room_runtime::RoomLayout::chat();
        c.execute(
            "INSERT INTO agent_room_spaces(owner,room,primary_space_id,spaces,service_bindings) VALUES(?,'room',?,?,?)",
            params![
                owner,
                layout.primary.as_str(),
                serde_json::to_string(&layout.spaces)?,
                serde_json::to_string(&layout.bindings)?
            ],
        )?;
        for (id, at, name) in [
            (check(1), 11, None),
            (check(2), 12, Some("Patrol crew")),
            (check(3), 13, None),
            (check(4), 13, None),
            ("worker".to_owned(), 14, None),
        ] {
            c.execute(
                "INSERT INTO agent_room_members(owner,session,member_session,added_at,display_name) VALUES(?,'room',?,?,?)",
                params![owner, id, at, name],
            )?;
        }
    }

    let root = RootStore::open(owner, &migrations).await?;
    let data = root.data_writer()?;
    let rooms = RoomStore::new(data.clone(), run_owner);
    let roster = async || -> Result<Vec<_>, maka_event_log::StoreError> {
        Ok(rooms
            .state("room")
            .await?
            .members
            .into_iter()
            .map(|m| {
                (
                    m.session_id,
                    m.title,
                    m.added_at,
                    m.plan.map(|p| p.checked_at),
                )
            })
            .collect())
    };
    let other = ("worker".to_owned(), "worker".to_owned(), Some(14), None);
    let seat = |n: u32, name: &str| (check(n), name.to_owned(), Some(11), Some(u64::from(n)));
    assert_eq!(roster().await?, [seat(3, "Patrol crew"), other.clone()]);

    let responder = || rooms.active_default_responder("room");
    assert_eq!(responder().await?, Some(check(3)));

    let add = |n: u32| rooms.add_members_statement("room".into(), vec![check(n)], UnixMillis(20));
    let list_revision = || {
        Connection::open(&db)?.query_row("SELECT revision FROM agent_catalog_revision", [], |row| {
            row.get::<_, i64>(0)
        })
    };
    let before = list_revision()?;
    data.write(add(6)).await?;
    assert_ne!(list_revision()?, before);
    assert_eq!(roster().await?, [seat(6, "Patrol crew"), other.clone()]);
    assert_eq!(responder().await?, Some(check(6)));
    data.write(add(5)).await?;
    assert_eq!(roster().await?, [seat(6, "Patrol crew"), other.clone()]);

    // An open check takes the seat of a later one that is archived, and gives it to no archived one.
    root.set_session_archived::<serde_json::Value>(&check(6), true, 30)
        .await?;
    data.write(add(5)).await?;
    assert_eq!(roster().await?, [seat(5, "Patrol crew"), other.clone()]);
    data.write(add(6)).await?;
    assert_eq!(roster().await?, [seat(5, "Patrol crew"), other.clone()]);

    // A window that still shows an earlier check reaches the plan.
    data.write(rooms.set_default_responder_statement("room".into(), None))
        .await?;
    data.write(rooms.set_default_responder_statement("room".into(), Some(check(1))))
        .await?;
    assert_eq!(responder().await?, Some(check(5)));
    assert_eq!(
        rooms
            .seats("room", vec![check(1), "worker".into(), check(2)])
            .await?,
        [check(5), "worker".to_owned()]
    );

    // So does an open check when the one that holds the seat is removed.
    let held = root.get_session::<Value>(&check(5)).await?.unwrap();
    root.remove_session_family(&check(5), held.revision).await?;
    data.write(add(2)).await?;
    assert_eq!(roster().await?, [seat(2, "Patrol crew"), other.clone()]);

    data.write(rooms.rename_member_statement("room".into(), None, check(3), "Night watch".into()))
        .await?;
    assert_eq!(roster().await?, [seat(2, "Night watch"), other.clone()]);
    data.write(rooms.remove_members_statement("room".into(), vec![check(3)]))
        .await?;
    assert_eq!(roster().await?, [other]);
    root.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn upgrade_only_promotes_workers_with_a_successful_local_detach_receipt()
-> Result<(), Box<dyn std::error::Error>> {
    use maka_agent_facts::artifact::content_digest;
    use maka_agent_state::session_catalog::SessionCatalog;
    use maka_event_log::content;
    use maka_plugin_core::operation::OperationResult;

    let temp = tempfile::tempdir()?;
    let owner = Arc::new(RootOwner::create(
        &temp.path().join("root"),
        &RootNamespaces {
            ownership: temp.path().join("owners"),
            control: temp.path().join("control"),
        },
    )?);
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let mut migrations = [ROOT_MIGRATIONS, MIGRATIONS].concat();
    migrations.sort_by_key(|m| m.version);
    let old = RootStore::open(
        owner.clone(),
        &migrations[..migrations.partition_point(|m| m.version < 129)],
    )
    .await?;
    old.create_session("ma_a_baka", "baka", &json!({"title":"Baka"}), 1)
        .await?;
    for id in ["ma_a_chat", "ma_a_worker", "ma_a_peer"] {
        old.create_session(
            id,
            id,
            &json!({"title":id,"parentSessionId":"ma_a_baka"}),
            2,
        )
        .await?;
    }
    old.create_session("ma_a_next", "next", &json!({"title":"Baka"}), 3)
        .await?;
    for (id, parent) in [
        ("ma_a_ordinary", "ma_a_baka"),
        ("ma_a_late_worker_child", "ma_a_worker"),
        ("ma_a_late_ordinary_child", "ma_a_ordinary"),
        ("ma_a_current_worker", "ma_a_next"),
    ] {
        old.create_session(id, id, &json!({"title":id,"parentSessionId":parent}), 4)
            .await?;
    }
    old.shutdown().await?;
    drop(old);
    let run_owner: RunOwner = serde_json::from_value(json!({
        "deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]
    }))?;
    {
        let c = Connection::open(&db)?;
        c.execute_batch(
            "INSERT INTO application_operation_contracts(digest,contract_json) VALUES('digest','{}');
             INSERT INTO plugin_data VALUES('maka.baka','profile','ma_a_former/ma_a_baka',1,'{}'),
                ('maka.baka','profile','ma_a_former/ma_a_next',1,'{}'),
                ('maka.baka','profile','ma_a_baka',2,json_object('sessionId','ma_a_next'));",
        )?;
        for (id, domain, kind) in [
            ("ma_a_chat", "local", "detach_item"),
            ("ma_a_worker", "local", "set_mode"),
            ("ma_a_peer", "peer", "detach"),
        ] {
            let qualified = format!("maka://root/{domain}/session/{id}");
            let bytes = serde_json::to_vec(&OperationResult::Success {
                value: json!({"id":qualified}),
            })?;
            let result = content::put(&c, &content_digest(&bytes), &bytes)?;
            c.execute(
                "INSERT INTO plugin_data VALUES('maka.baka','profile',?1,2,NULL),('maka.baka','profile',?2,2,NULL)",
                params![format!("ma_a_watch/{id}"),format!("ma_a_cursor/{qualified}")],
            )?;
            c.execute(
                r#"INSERT INTO application_operations(
                    deployment,namespace,operation,source_revision,request_json,request_encoding,
                    outcome_content_id,outcome_json,cleanup_json,contract_digest)
                   VALUES(?1,?2,?3,1,?4,0,?5,'{"kind":"returned","result_version":1}','{"kind":"confirmed"}','digest')"#,
                params![run_owner.deployment.to_string(), serde_json::to_string(&run_owner.namespace)?, Uuid::new_v4().to_string(),
                    json!({"method":"changeBakaWorkItem","source":{"stateDomain":"local"},"input":{"kind":kind,"id":qualified}}).to_string(), result],
            )?;
        }
    }
    let root = RootStore::open(owner, &migrations).await?;
    let catalog = SessionCatalog::new(root.data_writer()?, run_owner, "ma_a_".into())?;
    for (id, visible) in [
        ("ma_a_chat", true),
        ("ma_a_worker", false),
        ("ma_a_peer", false),
    ] {
        let row = catalog.record(id).await?.unwrap();
        assert_eq!(row.baka_chat, Some(visible), "{id}");
        assert_eq!(row.ancestor_ids, ["ma_a_baka"]);
    }
    for (id, ownership) in [
        ("ma_a_ordinary", None),
        ("ma_a_late_ordinary_child", None),
        ("ma_a_late_worker_child", Some(false)),
        ("ma_a_current_worker", Some(false)),
    ] {
        assert_eq!(
            catalog.record(id).await?.unwrap().baka_chat,
            ownership,
            "{id}"
        );
    }
    root.shutdown().await?;
    Ok(())
}
