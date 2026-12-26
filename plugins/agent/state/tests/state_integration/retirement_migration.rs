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

use maka_event_log::{
    ROOT_MIGRATIONS, RootStore,
    root::{ROOT_DATABASE, RootNamespaces, RootOwner},
    sessions::SessionRetirement,
};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{path::Path, sync::Arc};
use tempfile::tempdir;
use uuid::Uuid;

const CONVERGE_VERSION: i64 = 97;

fn migrations() -> Vec<maka_event_log::migration::Migration> {
    let mut migrations: Vec<_> = ROOT_MIGRATIONS
        .iter()
        .chain(maka_agent_state::MIGRATIONS)
        .copied()
        .collect();
    migrations.sort_by_key(|migration| migration.version);
    migrations
}

async fn open(
    owner: &Arc<RootOwner>,
    migrations: &[maka_event_log::migration::Migration],
) -> Arc<RootStore> {
    Arc::new(RootStore::open(owner.clone(), migrations).await.unwrap())
}

fn seed_legacy_fences(db: &Path) {
    let connection = Connection::open(db).unwrap();
    maka_event_log::content::register_sql_functions(&connection).unwrap();
    for session in ["s_archived", "s_fenced", "s_removing"] {
        connection
            .execute(
                "INSERT INTO session_processes(id, session_id, cleaned) VALUES (?1, ?2, 0)",
                params![Uuid::new_v4().to_string(), session],
            )
            .unwrap();
    }
    connection
        .execute(
            "UPDATE session_control SET archived = 1 WHERE id = 's_archived'",
            [],
        )
        .unwrap();
    for session in ["s_archived", "s_fenced"] {
        connection
            .execute(
                "INSERT INTO session_retirements(session_id, remove_session, completed)
                 VALUES (?1, 0, 0)",
                params![session],
            )
            .unwrap();
    }
    connection
        .execute(
            "INSERT INTO session_retirements(session_id, remove_session, completed)
             VALUES ('s_removing', 1, 0)",
            [],
        )
        .unwrap();
}

async fn create_session(store: &RootStore, id: &str, title: &str) {
    store
        .create_session(
            id,
            &format!("fp-{id}"),
            &json!({"title": title, "labels": [], "pinned": false}),
            1000,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn migration_converges_legacy_archive_fences() {
    let dir = tempdir().unwrap();
    let owner = Arc::new(
        RootOwner::create(
            &dir.path().join("root"),
            &RootNamespaces {
                ownership: dir.path().join("owners"),
                control: dir.path().join("control"),
            },
        )
        .unwrap(),
    );
    let db = owner.canonical_path().join(ROOT_DATABASE);
    let all = migrations();
    let before_converge: Vec<_> = all
        .iter()
        .filter(|migration| migration.version < CONVERGE_VERSION)
        .copied()
        .collect();

    {
        let store = open(&owner, &before_converge).await;
        create_session(&store, "s_archived", "Archived").await;
        create_session(&store, "s_fenced", "Fenced").await;
        create_session(&store, "s_removing", "Removing").await;
        store.shutdown().await.unwrap();
    }
    seed_legacy_fences(&db);

    {
        let store = open(&owner, &before_converge).await;
        assert_eq!(
            store.session_retirement("s_archived").await.unwrap(),
            Some(SessionRetirement::Archiving)
        );
        assert_eq!(
            store.session_retirement("s_fenced").await.unwrap(),
            Some(SessionRetirement::Archiving)
        );
        assert_eq!(
            store.session_retirement("s_removing").await.unwrap(),
            Some(SessionRetirement::Removing)
        );
        assert!(
            !store.session_retirement_ready("s_archived").await.unwrap(),
            "a legacy uncleaned process must block archive settlement before reclaim"
        );
        assert!(
            !store.session_retirement_ready("s_removing").await.unwrap(),
            "a legacy uncleaned process must block removal settlement before reclaim"
        );
        store.shutdown().await.unwrap();
    }

    let store = open(&owner, &all).await;
    assert_eq!(
        store.session_retirement("s_archived").await.unwrap(),
        None,
        "0097 must converge the legacy archive fence into session_control.archived"
    );
    assert!(
        !store.session_retirement_ready("s_archived").await.unwrap(),
        "a converged archive is not a pending retirement"
    );
    assert_eq!(
        store.session_retirement("s_fenced").await.unwrap(),
        None,
        "0097 must converge an archive fence whose archived flag was never set"
    );
    assert_eq!(
        store.session_retirement("s_removing").await.unwrap(),
        Some(SessionRetirement::Removing),
        "0097 must not converge removal fences"
    );
    assert!(
        store.session_retirement_ready("s_removing").await.unwrap(),
        "0097 must reclaim legacy process rows so removal can settle"
    );
    assert_eq!(
        store.finish_session_retirement("s_removing").await.unwrap(),
        SessionRetirement::Removed
    );
    store.shutdown().await.unwrap();
    drop(store);

    let connection = Connection::open(&db).unwrap();
    let archived: bool = connection
        .query_row(
            "SELECT archived FROM session_control WHERE id = 's_archived'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        archived,
        "the converged archive must stay archived in session_control"
    );
    let fenced: bool = connection
        .query_row(
            "SELECT archived FROM session_control WHERE id = 's_fenced'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(fenced, "0097 must archive a legacy fence in place");
    let fences: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM session_retirements WHERE session_id = 's_archived'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(fences, 0, "the legacy archive fence must be removed");
    let processes: i64 = connection
        .query_row("SELECT COUNT(*) FROM session_processes", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(processes, 0, "0097 must reclaim legacy process rows");
}
