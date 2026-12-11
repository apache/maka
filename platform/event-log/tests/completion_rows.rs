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

use maka_event_log::root::{RootNamespaces, RootOwner};
use maka_event_log::{ROOT_MIGRATIONS, RootStore};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

async fn open_store(base: &Path) -> RootStore {
    let ns = RootNamespaces {
        ownership: base.join("owners"),
        control: base.join("control"),
    };
    let owner = Arc::new(RootOwner::create(&base.join("root"), &ns).unwrap());
    RootStore::open(owner, ROOT_MIGRATIONS).await.unwrap()
}

fn open_db(base: &Path) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(base.join("root/runtime-rust.sqlite")).unwrap();
    db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    db
}

#[tokio::test]
async fn undecodable_completion_rows_do_not_hide_later_entries() {
    let temp = tempfile::tempdir().unwrap();
    let store = open_store(temp.path()).await;
    for message in ["aaa", "bbb", "ccc"] {
        store
            .register_message_completion("s_", "s_worker", message, "s_child", json!({}))
            .await
            .unwrap();
    }
    let keys: Vec<String> = store
        .message_completions("s_", None)
        .await
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.key)
        .collect();
    assert_eq!(keys.len(), 3);

    let bad = keys[1].clone();
    let numeric = format!("{}/000numeric", keys[0].rsplit_once('/').unwrap().0);
    let db = open_db(temp.path());
    db.execute(
        "UPDATE plugin_data SET value_json=?1 WHERE package_id='maka.agent.completions' AND scope_id='profile' AND key=?2",
        rusqlite::params![r#"{"bad":true}"#, bad],
    )
    .unwrap();
    db.execute(
        "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
        rusqlite::params![numeric, r#"{"recipient":123,"message_id":456}"#],
    )
    .unwrap();
    // A BLOB whose bytes are valid JSON passes the json_valid CHECK but cannot be read
    // as TEXT, so it must still degrade to an invalid row rather than fail the page.
    let blob = format!("{}/001blob", keys[0].rsplit_once('/').unwrap().0);
    db.execute(
        "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
        rusqlite::params![
            blob,
            &br#"{"session_id":"s_worker","message_id":"ddd","recipient":"s_child","request":{},"notification":null}"#[..]
        ],
    )
    .unwrap();
    let null_fields = format!("{}/002null", keys[0].rsplit_once('/').unwrap().0);
    db.execute(
        "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
        rusqlite::params![null_fields, r#"{"recipient":null,"message_id":null}"#],
    )
    .unwrap();
    drop(db);

    let page = store.message_completions("s_", None).await.unwrap();
    assert_eq!(
        page.entries
            .iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>(),
        vec![keys[0].as_str(), keys[2].as_str()]
    );
    assert_eq!(page.invalid.len(), 4);
    for key in [&bad, &numeric, &blob, &null_fields] {
        assert!(
            page.invalid.iter().any(|(invalid, _)| invalid == key),
            "{key} must be reported invalid"
        );
    }
    assert_eq!(page.last.as_deref(), Some(keys[2].as_str()));

    let next = store
        .message_completions("s_", Some(&keys[0]))
        .await
        .unwrap();
    assert_eq!(
        next.entries
            .iter()
            .map(|entry| entry.key.as_str())
            .collect::<Vec<_>>(),
        vec![keys[2].as_str()]
    );
    assert_eq!(next.invalid.len(), 1);
    assert_eq!(next.invalid[0].0, bad);
    assert_eq!(next.last.as_deref(), Some(keys[2].as_str()));

    assert!(
        store
            .has_message_completions("s_", "s_worker", "s_child")
            .await
            .unwrap()
    );

    let db = open_db(temp.path());
    assert!(
        maka_event_log::root_store::completions::any_message_completion(
            &db,
            "s_",
            "s_worker",
            |recipient, message| Ok(recipient == "s_child" && message == "ccc"),
        )
        .unwrap()
    );
    assert!(
        !maka_event_log::root_store::completions::any_message_completion(
            &db,
            "s_",
            "s_worker",
            |recipient, message| Ok(recipient == "s_child" && message == "bbb"),
        )
        .unwrap()
    );
    drop(db);

    for key in [&bad, &numeric, &blob, &null_fields, &keys[0], &keys[2]] {
        store
            .settle_message_completion("s_", key, None)
            .await
            .unwrap();
    }
    assert!(
        !store
            .has_message_completions("s_", "s_worker", "s_child")
            .await
            .unwrap()
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn completion_cursor_advances_across_a_page_of_undecodable_rows() {
    let temp = tempfile::tempdir().unwrap();
    let store = open_store(temp.path()).await;
    for message in ["aaa", "bbb", "ccc"] {
        store
            .register_message_completion("s_", "s_worker", message, "s_child", json!({}))
            .await
            .unwrap();
    }
    let pair = store.message_completions("s_", None).await.unwrap().entries[0]
        .key
        .rsplit_once('/')
        .unwrap()
        .0
        .to_owned();
    let db = open_db(temp.path());
    let tx = db.unchecked_transaction().unwrap();
    for index in 0..64u32 {
        tx.execute(
            "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
            rusqlite::params![format!("{pair}/{index:08x}"), r#"{"bad":true}"#],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    drop(db);

    let first = store.message_completions("s_", None).await.unwrap();
    assert!(first.entries.is_empty());
    assert_eq!(first.invalid.len(), 64);
    let last = first.last.unwrap();

    let second = store.message_completions("s_", Some(&last)).await.unwrap();
    assert_eq!(second.invalid.len(), 0);
    assert_eq!(
        second.entries.len(),
        3,
        "entries after a full page of undecodable rows must still be reachable"
    );
    store.close().await.unwrap();
}
