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

use crate::{ConfigError, Result};
use maka_event_log::migration::{self, Migration};
use maka_event_log::{
    StoreError,
    connection::{ConnectionAuthority, OpenOptions as ConnectionOptions, OwnedConnection},
    root::RootOwner,
};
use rusqlite::Connection;
#[cfg(not(windows))]
use std::fs::OpenOptions;
use std::sync::Arc;

static MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        description: "configuration",
        sql: include_str!("../migrations/0001_configuration.sql"),
        configure: None,
        data: None,
    },
    Migration {
        version: 2,
        description: "message predictions",
        sql: include_str!("../migrations/0002_message_predictions.sql"),
        configure: None,
        data: None,
    },
    Migration {
        version: 3,
        description: "host peer access",
        sql: include_str!("../migrations/0003_host_peer_access.sql"),
        configure: None,
        data: None,
    },
    Migration {
        version: 4,
        description: "host peer pairing",
        sql: include_str!("../migrations/0004_host_peer_pairing.sql"),
        configure: None,
        data: None,
    },
    Migration {
        version: 5,
        description: "project mcp decision",
        sql: include_str!("../migrations/0005_project_mcp_decision.sql"),
        configure: None,
        data: None,
    },
    Migration {
        version: 6,
        description: "host remote transport",
        sql: include_str!("../migrations/0006_host_remote_transport.sql"),
        configure: None,
        data: None,
    },
    Migration::sql(
        7,
        "directory-managed Host peer access",
        include_str!("../migrations/0007_peer_access_directory.sql"),
    ),
    Migration::sql(
        8,
        "memory epoch",
        include_str!("../migrations/0008_memory_epoch.sql"),
    ),
    Migration::sql(
        9,
        "decisions policy",
        include_str!("../migrations/0009_decisions_policy.sql"),
    ),
    Migration::sql(
        10,
        "channels",
        include_str!("../migrations/0010_channels.sql"),
    ),
    Migration::sql(
        11,
        "channel proactive routing",
        include_str!("../migrations/0011_channel_proactive_routing.sql"),
    ),
    Migration::sql(
        12,
        "require consent for global memory extraction",
        include_str!("../migrations/0012_global_memory_extraction.sql"),
    ),
    Migration::sql(
        13,
        "channel attachments",
        include_str!("../migrations/0013_channel_attachments.sql"),
    ),
    Migration::sql(
        14,
        "channel outbox recipient sequence index",
        include_str!("../migrations/0014_channel_outbox_recipient_seq.sql"),
    ),
    Migration::sql(
        15,
        "computer risk",
        include_str!("../migrations/0015_computer_risk.sql"),
    ),
    Migration::sql(
        16,
        "cross-server model shares",
        include_str!("../migrations/0016_model_shares.sql"),
    ),
    Migration::sql(
        17,
        "model share token limits",
        include_str!("../migrations/0017_model_share_token_limits.sql"),
    ),
    Migration::sql(
        18,
        "explicit Host administrators",
        include_str!("../migrations/0018_host_admin.sql"),
    ),
    Migration::sql(
        19,
        "dynamic effort",
        include_str!("../migrations/0019_dynamic_effort.sql"),
    ),
    Migration::sql(
        20,
        "rename bot to baka",
        include_str!("../migrations/0020_rename_bot_to_baka.sql"),
    ),
    Migration::sql(
        21,
        "Baka appearance",
        include_str!("../migrations/0021_baka_appearance.sql"),
    ),
];

pub(crate) fn unsigned(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| ConfigError::Invalid("negative database revision".into()))
}

pub(super) async fn open(owner: Arc<RootOwner>) -> Result<OwnedConnection> {
    let path = owner.canonical_path().join("configuration-rust.sqlite");
    #[cfg(not(windows))]
    let file = {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        options.open(&path)?
    };
    #[cfg(windows)]
    let file = {
        use maka_event_log::root::windows::{
            create_private_file, file_identity, open_nofollow, validate_private,
        };
        let file = match create_private_file(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                open_nofollow(&path, true)?
            }
            Err(error) => return Err(error.into()),
        };
        validate_private(&file)?;
        if !file.metadata()?.is_file() || file_identity(&file)?.links != 1 {
            return Err(ConfigError::Invalid(
                "credential database must be private and singly linked".into(),
            ));
        }
        file
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(ConfigError::Invalid(
                "credential database must be private and singly linked".into(),
            ));
        }
    }
    owner.validate_current()?;
    let connection = OwnedConnection::open(
        ConnectionOptions::file(path),
        ConnectionAuthority::Root(owner),
        |connection| initialize(connection),
    )
    .await?;
    drop(file);
    Ok(connection)
}

fn initialize(connection: &Connection) -> std::result::Result<(), StoreError> {
    // Native plugin owners may open this Root concurrently. Hold the actual
    // database writer transaction across schema inspection and migration.
    let tx =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)?;
    initialize_schema(&tx)?;
    tx.commit()?;
    // Bounded configuration transactions do not need to change the persistent
    // journal mode. Switching to WAL here would race another opening writer.
    connection.execute_batch("PRAGMA synchronous = FULL; PRAGMA secure_delete = ON;")?;
    crate::pricing::initialize(connection)?;
    Ok(())
}

fn initialize_schema(connection: &Connection) -> std::result::Result<(), StoreError> {
    let application_id: i64 = connection
        .prepare_cached("PRAGMA application_id")?
        .query_row(rusqlite::params![], |row| row.get(0))?;
    let version: i64 = connection
        .prepare_cached("PRAGMA user_version")?
        .query_row(rusqlite::params![], |row| row.get(0))?;
    let tables: i64 = connection
        .prepare_cached(
            "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )?
        .query_row(rusqlite::params![], |row| row.get(0))?;
    if !((application_id == 0 && version == 0 && tables == 0)
        || (application_id == 0x4d414b43 && matches!(version, 0..=1)))
    {
        return Err(StoreError::UnsupportedDatabase);
    }
    let ledger: bool = connection.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = '_sqlx_migrations')")?.query_row(rusqlite::params![], |row| row.get(0))?;
    if (version == 0 && tables != i64::from(ledger)) || (version == 1 && !ledger) {
        return Err(StoreError::UnsupportedDatabase);
    }
    if ledger {
        let applied: i64 = connection
            .prepare_cached("SELECT COUNT(*) FROM _sqlx_migrations")?
            .query_row(rusqlite::params![], |row| row.get(0))?;
        if (version == 0) != (applied == 0) {
            return Err(StoreError::UnsupportedDatabase);
        }
    }
    // Stamp identity before creating the ledger so interrupted setup can retry.
    if application_id == 0 {
        connection.execute("PRAGMA application_id = 1296124739", rusqlite::params![])?;
    }
    migration::run(connection, MIGRATIONS)?;
    Ok(())
}

#[test]
fn v16_model_shares_upgrade_with_identity_and_unique_keys_intact() {
    let db = Connection::open_in_memory().unwrap();
    migration::run(&db, &MIGRATIONS[..16]).unwrap();
    db.execute_batch(
        "INSERT INTO model_shares (share_id, secret_hash, scope_json, invite_expires_at_ms,
            created_at_ms, updated_at_ms) VALUES ('s', zeroblob(32), '{}', 10, 1, 2);
         INSERT INTO model_share_sources VALUES (
            'id', 'peer', 's', 'root', 'name', 'note', 'key', '{}', '{}', 'active', 42, 1, 2, 3);",
    )
    .unwrap();
    migration::run(&db, MIGRATIONS).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE model_shares SET token_limit = 5
         WHERE share_id = 's' AND token_limit IS NULL AND tokens_used = 0",
            [],
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.execute(
            "UPDATE model_share_sources SET state = 'exhausted', token_limit = 5, tokens_used = 6
         WHERE source_id = 'id' AND key_file = 'key' AND state = 'active' AND expires_at_ms = 42
           AND last_connected_at_ms = 3 AND token_limit IS NULL AND tokens_used = 0",
            [],
        )
        .unwrap(),
        1
    );
    let duplicate = db.execute(
        "INSERT INTO model_share_sources (source_id, provider_peer_id, share_id, provider_root_id,
            provider_name, key_file, routes_json, scope_summary_json, state, created_at_ms, updated_at_ms)
         VALUES ('other', 'peer', 's', 'root', 'name', 'other-key', '{}', '{}', 'active', 1, 2)",
        [],
    ).unwrap_err();
    assert_eq!(
        duplicate.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
}

#[test]
fn v20_rename_bot_to_baka_migrates_outbox_and_policy() {
    let db = Connection::open_in_memory().unwrap();
    migration::run(&db, &MIGRATIONS[..19]).unwrap();
    db.execute_batch(
        r#"INSERT INTO channel_accounts (
            id, deployment, installation, provider_package, revision, generation,
            channel_kind, enabled, config, deleted, status, updated_at
         ) VALUES ('acc-1', 'dep-1', '["inst-1"]', 'pkg.tg', 1, 1, 'telegram', 1, '{}', 0, 'stopped', 1);
         INSERT INTO channel_outbox (
            account_id, generation, inbox_sequence, bot_session_id, bot_outbox_sequence,
            chunk_index, conversation_id, sender_id, reply_target, text,
            status, attempts, next_attempt_at, updated_at
         ) VALUES
            ('acc-1', 1, NULL, 'baka-s1', 7, 0, 'conv-1', 'user-1', '{}', 'hello', 'pending', 0, 0, 1),
            ('acc-1', 1, NULL, 'interaction:req-9', 1, 0, 'conv-1', 'user-1', '{}', 'confirm?', 'pending', 0, 0, 2);
         INSERT INTO runtime_policy (singleton, document, memory_epoch)
         VALUES (1, '{"revision":3,"policy":{"botChoiceAutoExpire":"24h"}}', 0);"#,
    )
    .unwrap();

    migration::run(&db, MIGRATIONS).unwrap();
    // Re-running migration runner is idempotent.
    migration::run(&db, MIGRATIONS).unwrap();

    let rows: Vec<(Option<String>, i64)> = db
        .prepare("SELECT baka_session_id, baka_outbox_sequence FROM channel_outbox ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(
        rows,
        vec![
            (Some("baka-s1".to_owned()), 7),
            (Some("interaction:req-9".to_owned()), 1),
        ]
    );

    // Check constraints and unique index survived column rename.
    let bad_row = db
        .execute(
            "INSERT INTO channel_outbox (
                account_id, generation, inbox_sequence, baka_session_id, baka_outbox_sequence,
                chunk_index, conversation_id, sender_id, reply_target, text,
                status, attempts, next_attempt_at, updated_at
             ) VALUES ('acc-1', 1, NULL, NULL, 1, 0, 'conv-1', 'user-1', '{}', 'bad', 'pending', 0, 0, 3)",
            [],
        )
        .unwrap_err();
    assert_eq!(
        bad_row.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );

    let (baka_expire, old_expire): (Option<String>, Option<String>) = db
        .query_row(
            "SELECT json_extract(document, '$.policy.bakaChoiceAutoExpire'),
                    json_extract(document, '$.policy.botChoiceAutoExpire')
             FROM runtime_policy WHERE singleton = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(baka_expire.as_deref(), Some("24h"));
    assert_eq!(old_expire, None);
}
