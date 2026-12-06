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
];

pub(crate) fn initialize_connection(
    connection: &SqliteConnection,
    catalog: &[crate::migration::Migration],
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
    // A fresh file needs pointer-map pages before the migration runner creates its first table.
    // Reclamation can then return space in small steps without a full VACUUM.
    if tables == 0 {
        connection.execute("PRAGMA auto_vacuum = INCREMENTAL", rusqlite::params![])?;
    }
    // Establish Rust identity before the migration runner creates its migration ledger, so a
    // crash before migration 1 is distinguishable from an unrelated database.
    if application_id == 0 {
        connection.execute_batch("PRAGMA application_id = 1296124754")?;
    }
    crate::migration::run(connection, catalog)?;
    // Every commit rewrites the same hot pages, so copy them back every 4,000 pages instead of
    // 1,000. 4,000 pages of 4 KiB still fit within journal_size_limit.
    connection.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA temp_store = FILE; PRAGMA journal_size_limit = 16777216; PRAGMA wal_autocheckpoint = 4000;",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    /// SQLite 3.54.1 masks Unix write sizes with 0x1ffff, and the statement-journal
    /// spill copy is written in STMTJRNL_SPILL-sized chunks.
    #[test]
    fn statement_journal_spill_threshold_stays_below_unix_write_mask() {
        let conn = Connection::open_in_memory().expect("open sqlite db");
        let mut stmt = conn.prepare("PRAGMA compile_options").expect("prepare");
        let spill: i64 = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .expect("compile options")
            .map(|option| option.expect("compile option"))
            .find_map(|option| option.strip_prefix("STMTJRNL_SPILL=")?.parse().ok())
            .expect("STMTJRNL_SPILL is set in .cargo/config.toml");
        assert!(
            (0..0x20000).contains(&spill),
            "STMTJRNL_SPILL={spill} must be below 128 KiB"
        );
    }

    /// Regression test for SQLITE_STMTJRNL_SPILL=4194304 causing SQLITE_FULL (13)
    /// when a SAVEPOINT statement journal spills past 4 MiB on Unix (4194304 & 0x1ffff == 0).
    #[test]
    fn savepoint_subjournal_exceeding_4mib_commits_without_sqlite_full() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("subjournal.db");
        let conn = Connection::open(&path).expect("open sqlite db");
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA temp_store = FILE;",
        )
        .expect("pragmas");
        conn.execute_batch("CREATE TABLE bulk(id INTEGER PRIMARY KEY, payload BLOB NOT NULL);")
            .expect("create table");
        let payload = vec![b'a'; 3072];
        conn.execute_batch("BEGIN IMMEDIATE;").expect("begin seed");
        {
            let mut stmt = conn
                .prepare("INSERT INTO bulk(id, payload) VALUES (?1, ?2)")
                .expect("prepare seed");
            for i in 1..=1600i64 {
                stmt.execute(rusqlite::params![i, &payload])
                    .expect("insert seed row");
            }
        }
        conn.execute_batch("COMMIT;").expect("commit seed");

        // Update 1,600 ~3 KiB rows (~1,600 4 KiB pages > 4 MiB subjournal) inside a SAVEPOINT.
        let updated = vec![b'b'; 3072];
        conn.execute_batch("BEGIN IMMEDIATE; SAVEPOINT durable_request;")
            .expect("begin savepoint");
        conn.execute("UPDATE bulk SET payload = ?1", rusqlite::params![&updated])
            .expect("bulk update inside savepoint must spill subjournal without SQLITE_FULL");
        conn.execute_batch("RELEASE SAVEPOINT durable_request; COMMIT;")
            .expect("release and commit");
    }
}
