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

use rusqlite::Connection as SqliteConnection;

use crate::StoreError;

/// Base Root schema; products compose this with their domain migrations.
pub const ROOT_MIGRATIONS: &[crate::migration::Migration] = &[
    crate::migration::Migration {
        version: 1,
        description: "runtime",
        sql: include_str!("../migrations/0001_runtime.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration {
        version: 23,
        description: "plugin_data_live",
        sql: include_str!("../migrations/0023_plugin_data_live.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration {
        version: 36,
        description: "deferred content release",
        sql: include_str!("../migrations/0036_pending_content_release.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration {
        version: 42,
        description: "checkpoint repository",
        sql: include_str!("../migrations/0042_checkpoint_repository.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration {
        version: 63,
        description: "compress contents",
        sql: include_str!("../migrations/0063_compress_contents.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: None,
    },
    crate::migration::Migration {
        version: 65,
        description: "compress application tables",
        sql: include_str!("../migrations/0065_compress_application_tables.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: Some(crate::applications::migrate_v65::migrate_compress_application_tables),
    },
    crate::migration::Migration {
        version: 72,
        description: "checkpoint handoff preparation",
        sql: include_str!("../migrations/0072_checkpoint_handoff.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration {
        version: 77,
        description: "content payload sizes projection",
        sql: include_str!("../migrations/0077_content_payload_sizes.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration {
        version: 79,
        description: "ui contribution panel to stage",
        sql: include_str!("../migrations/0079_ui_contribution_panel_to_stage.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: Some(crate::applications::migrate_v79::migrate_ui_contribution_panel_to_stage),
    },
    crate::migration::Migration {
        version: 81,
        description: "publish notes endpoint on upgraded product roots",
        sql: include_str!("../migrations/0081_publish_notes_endpoint.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: Some(crate::applications::migrate_v81::migrate_publish_notes_endpoint),
    },
    crate::migration::Migration {
        version: 82,
        description: "remove retired native grants from persisted launch and baseline",
        sql: include_str!("../migrations/0082_remove_native_grants.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: Some(crate::applications::migrate_v82::migrate_remove_native_grants),
    },
    crate::migration::Migration {
        version: 84,
        description: "keep only the reported Run in persisted Bot worker watches",
        sql: include_str!("../migrations/0084_bot_watch_notified.sql"),
        configure: None,
        data: Some(migrate_bot_watch_notified),
    },
    crate::migration::Migration {
        version: 85,
        description: "remove retired workspace roots and locations from persisted applications",
        sql: include_str!("../migrations/0085_remove_workspace_roots.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: Some(crate::applications::migrate_v85::migrate_remove_workspace_roots),
    },
    crate::migration::Migration {
        version: 91,
        description: "add solid zstd content_packs storage for settled contents and application tables",
        sql: include_str!("../migrations/0091_content_packs.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: Some(crate::content::packs::migrate_v91_app_tables),
    },
    crate::migration::Migration {
        version: 94,
        description: "store pack-eligible unpacked payloads in loose_contents",
        sql: include_str!("../migrations/0094_loose_contents.sql"),
        configure: Some(crate::content::register_sql_functions),
        data: None,
    },
    crate::migration::Migration {
        version: 97,
        description: "converge legacy archive retirements",
        sql: include_str!("../migrations/0097_converge_legacy_archive_retirements.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration {
        version: 99,
        description: "add partial index for non-app content_packs garbage collection",
        sql: include_str!("../migrations/0099_content_packs_gc.sql"),
        configure: None,
        data: None,
    },
    crate::migration::Migration::sql(
        113,
        "archive projects referenced only by child sessions",
        include_str!("../migrations/0113_archive_child_only_projects.sql"),
    ),
];

/// Values written before `RunId` are invocation ids, not UUIDs, and cannot decode.
fn migrate_bot_watch_notified(connection: &SqliteConnection) -> Result<(), StoreError> {
    let mut select = connection.prepare(
        "SELECT key, value_json FROM plugin_data
         WHERE package_id = 'maka.bot' AND scope_id = 'profile'
           AND key GLOB 'ma_*_watch/*' AND value_json IS NOT NULL",
    )?;
    let rows: Vec<(String, String)> = select
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    drop(select);
    let mut update = connection.prepare(
        "UPDATE plugin_data SET value_json = ?1
         WHERE package_id = 'maka.bot' AND scope_id = 'profile' AND key = ?2",
    )?;
    for (key, raw) in rows {
        let value: serde_json::Value = serde_json::from_str(&raw)?;
        let notified = value
            .get("notified")
            .and_then(serde_json::Value::as_str)
            .and_then(|run| {
                uuid::Uuid::parse_str(run)
                    .ok()
                    .filter(|uuid| !uuid.is_nil())
                    .map(|uuid| uuid.to_string())
            });
        let next = match notified {
            Some(run) => serde_json::json!({ "notified": run }),
            None => serde_json::json!({}),
        };
        if value != next {
            update.execute(rusqlite::params![next.to_string(), key])?;
        }
    }
    Ok(())
}

pub(crate) fn initialize_connection(
    connection: &SqliteConnection,
    catalog: &[crate::migration::Migration],
    db_path: Option<&std::path::Path>,
) -> Result<(), StoreError> {
    let application_id: i64 =
        connection.query_row("PRAGMA application_id", rusqlite::params![], |row| {
            row.get(0)
        })?;
    let version: i64 =
        connection.query_row("PRAGMA user_version", rusqlite::params![], |row| row.get(0))?;
    let tables: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        rusqlite::params![],
        |row| row.get(0),
    )?;
    if !((application_id == 0 && version == 0 && tables == 0)
        || (application_id == 0x4d414b52 && matches!(version, 0..=1)))
    {
        return Err(StoreError::UnsupportedDatabase);
    }
    let ledger: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = '_sqlx_migrations')", rusqlite::params![], |row| row.get(0))?;
    // Version zero is only a genuinely empty or interrupted initial setup.
    // Existing data is never adopted by creating a new migration ledger.
    if (version == 0 && tables != i64::from(ledger)) || (version == 1 && !ledger) {
        return Err(StoreError::UnsupportedDatabase);
    }
    if ledger {
        let applied: i64 = connection.query_row(
            "SELECT COUNT(*) FROM _sqlx_migrations",
            rusqlite::params![],
            |row| row.get(0),
        )?;
        if (version == 0) != (applied == 0) {
            return Err(StoreError::UnsupportedDatabase);
        }
    }
    // Blob offsets address the canonical serializer's UTF-8 bytes.
    if tables == 0 {
        connection.execute("PRAGMA encoding = 'UTF-8'", rusqlite::params![])?;
    }
    let encoding: String =
        connection.query_row("PRAGMA main.encoding", rusqlite::params![], |row| {
            row.get(0)
        })?;
    if encoding != "UTF-8" {
        return Err(StoreError::UnsupportedDatabase);
    }
    // A fresh file needs page_size and pointer-map pages before the migration runner creates
    // its first table. 16 KiB pages cut B-tree/overflow slack on compressed content blobs,
    // and INCREMENTAL allows returning freed space in small steps without a full VACUUM.
    if tables == 0 {
        connection.execute_batch("PRAGMA page_size = 16384; PRAGMA auto_vacuum = INCREMENTAL;")?;
    }
    // Establish Rust identity before the migration runner creates its migration ledger, so a
    // crash before migration 1 is distinguishable from an unrelated database.
    if application_id == 0 {
        connection.execute_batch("PRAGMA application_id = 1296124754")?;
    }
    // Spill large migration sort/temp tables to disk before data migrations run.
    connection.execute_batch("PRAGMA temp_store = FILE;")?;
    let upgrading_to_v94 = tables > 0
        && ledger
        && catalog.iter().any(|m| m.version == 94)
        && !connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version = 94)",
            [],
            |row| row.get::<_, bool>(0),
        )?;
    let mut progress_guard =
        db_path.map(crate::migration_status::StartupMigrationGuard::for_database);
    crate::migration::run_with_progress(connection, catalog, |progress| {
        if let Some(guard) = progress_guard.as_mut() {
            guard.update(progress);
        }
    })?;
    // One-time self-heal for pre-v94 databases that already accumulated unmergeable
    // contents leaf slack from in-place v91 content_packs updates. Runs while the
    // startup migration progress window is still visible and before WAL traffic starts.
    if upgrading_to_v94
        && connection.is_autocommit()
        && let Some(db_dir) = db_path.and_then(|p| p.parent())
        && let Ok(Some((contents_pgsize, mergeable_slack, live_db_bytes))) =
            crate::root_store::storage::read_contents_mergeable_slack(connection)
        && crate::root_store::storage::full_vacuum_reclaimable_bytes(
            contents_pgsize,
            mergeable_slack,
        ) > 0
        && crate::root_store::storage::has_enough_vacuum_disk_space(
            db_dir,
            live_db_bytes,
            crate::root_store::storage::VACUUM_DISK_HEADROOM_BYTES,
        )
    {
        if let Some(guard) = progress_guard.as_mut() {
            guard.update(&crate::migration::MigrationProgress {
                completed: 0,
                total: 1,
                version: 94,
                description: "compact content storage",
            });
        }
        match connection.execute_batch("VACUUM;") {
            Ok(()) => {
                let _ = connection.execute(
                    "UPDATE content_pack_state SET ops_cursor_rowid = 0 WHERE singleton = 1",
                    [],
                );
                let _ = connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            }
            Err(err) => {
                eprintln!(
                    "event-log v94 startup compact: best-effort VACUUM failed ({err}); continuing"
                );
            }
        }
    }
    drop(progress_guard);
    connection.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA temp_store = FILE; PRAGMA journal_size_limit = 67108864; PRAGMA wal_autocheckpoint = 4000;",
    )?;
    Ok(())
}

#[test]
fn migration_archives_only_projects_used_exclusively_by_children() {
    let db = SqliteConnection::open_in_memory().unwrap();
    let split = ROOT_MIGRATIONS.partition_point(|m| m.version < 113);
    crate::migration::run(&db, &ROOT_MIGRATIONS[..split]).unwrap();
    db.execute_batch(
        r#"
        INSERT INTO projects (id, identity, name, last_used_at, archived_at) VALUES
            ('empty', 'a', 'Manual', 1, NULL),
            ('child', 'b', 'Scratch', 2, NULL),
            ('mixed', 'c', 'Shared', 3, NULL),
            ('archived', 'd', 'Old', 4, 5);
        INSERT INTO project_identities SELECT id, id FROM projects;
        INSERT INTO project_identities VALUES ('old-id', 'mixed');
        INSERT INTO workspace_bindings
            SELECT id, 'agent', id, json_object('projectId', id), 0, 0 FROM project_identities;
        INSERT INTO session_control (id, fingerprint, revision, created_at, updated_at, archived, configuration) VALUES
            ('one', 'a', 1, 1, 1, 0, '{"workspace":{"id":"child"},"parentSessionId":"top"}'),
            ('two', 'b', 1, 1, 1, 0, '{"workspace":{"id":"mixed"},"parentSessionId":"top"}'),
            ('top', 'c', 1, 1, 1, 1, '{"workspace":{"id":"old-id"}}'),
            ('three', 'd', 1, 1, 1, 0, '{"workspace":{"id":"archived"},"parentSessionId":"top"}');
        "#,
    )
    .unwrap();
    crate::migration::run(&db, ROOT_MIGRATIONS).unwrap();
    let archived_at = |id: &str| {
        db.query_row(
            "SELECT archived_at FROM projects WHERE id = ?",
            [id],
            |row| row.get::<_, Option<i64>>(0),
        )
        .unwrap()
    };
    assert!(archived_at("child").unwrap() > 0);
    assert_eq!(archived_at("empty"), None);
    assert_eq!(archived_at("mixed"), None);
    assert_eq!(archived_at("archived"), Some(5));
}
