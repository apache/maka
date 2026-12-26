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
//! Native-dispatcher private records in the existing plugin_data namespace.
//! Keys are immutable task identities, never revision-addressed plugin objects.
//! Physical retirement is safe here and keeps polling independent of past tasks;
//! ordinary plugin KV clients retain their existing tombstone/CAS semantics.
use super::RootStore;
use crate::StoreError;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const PACKAGE: &str = "maka.agent.completions";

#[derive(Clone, Serialize, Deserialize)]
pub struct Completion {
    #[serde(skip)]
    pub key: String,
    pub session_id: String,
    pub message_id: String,
    pub recipient: String,
    pub request: serde_json::Value,
    pub notification: Option<serde_json::Value>,
}

/// One bounded scan. `last` advances past undecodable rows so callers never re-read
/// them, and `invalid` carries the keys plus decode errors for retirement diagnostics.
pub struct CompletionPage {
    pub entries: Vec<Completion>,
    pub invalid: Vec<(String, String)>,
    pub last: Option<String>,
}
fn owner_prefix(owner: &str) -> String {
    format!("v1/{}/", hex::encode(owner))
}
fn worker_prefix(owner: &str, worker: &str) -> String {
    format!("{}{}/", owner_prefix(owner), hex::encode(worker))
}
fn recipient_prefix(owner: &str, session: &str, recipient: &str) -> String {
    format!(
        "{}{}/",
        worker_prefix(owner, session),
        hex::encode(recipient)
    )
}
fn read(db: &Connection, key: &str) -> Result<Option<Completion>, StoreError> {
    let value: Option<String> = db.query_row(
        "SELECT value_json FROM plugin_data WHERE package_id=? AND scope_id='profile' AND key=?",
        rusqlite::params![PACKAGE, key], |r| r.get(0),
    ).optional()?;
    value
        .map(|value| {
            let mut entry: Completion = serde_json::from_str(&value)?;
            entry.key = key.to_owned();
            Ok(entry)
        })
        .transpose()
}
fn has_message_completions(
    db: &Connection,
    owner: &str,
    session: &str,
    recipient: &str,
) -> Result<bool, StoreError> {
    let prefix = recipient_prefix(owner, session, recipient);
    let upper = format!("{prefix}g");
    Ok(db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM plugin_data WHERE package_id=? AND scope_id='profile' AND key>=? AND key<?)",
    )?.query_row(rusqlite::params![PACKAGE, prefix, upper], |r| r.get(0))?)
}

pub fn any_message_completion(
    db: &Connection,
    owner: &str,
    worker: &str,
    mut matches: impl FnMut(&str, &str) -> Result<bool, StoreError>,
) -> Result<bool, StoreError> {
    let prefix = worker_prefix(owner, worker);
    let upper = format!("{prefix}g");
    let mut statement = db.prepare_cached(
        "SELECT CASE WHEN typeof(value_json)='text' THEN value_json END
         FROM plugin_data WHERE package_id=? AND scope_id='profile' AND key>=? AND key<?",
    )?;
    let mut rows = statement.query(rusqlite::params![PACKAGE, prefix, upper])?;
    while let Some(row) = rows.next()? {
        let Some(value) = row.get::<_, Option<String>>(0)? else {
            continue;
        };
        let Ok(entry) = serde_json::from_str::<Completion>(&value) else {
            continue;
        };
        if matches(&entry.recipient, &entry.message_id)? {
            return Ok(true);
        }
    }
    Ok(false)
}
impl RootStore {
    /// Called after message admission. Failure must not resend or reject that task.
    pub async fn register_message_completion(
        &self,
        owner: &str,
        session: &str,
        message: &str,
        recipient: &str,
        request: serde_json::Value,
    ) -> Result<(), StoreError> {
        self.require_open()?;
        for id in [owner, session, message, recipient] {
            crate::sessions::validate_id(id)?;
        }
        let entry = Completion {
            key: format!(
                "{}{}",
                recipient_prefix(owner, session, recipient),
                hex::encode(message)
            ),
            session_id: session.into(),
            message_id: message.into(),
            recipient: recipient.into(),
            request,
            notification: None,
        };
        let commits = self.log.commits.notice();
        self.log.connection.run(move |db| {
            let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
            if let Some(existing) = read(&tx, &entry.key)? {
                if existing.request != entry.request {
                    return Err(StoreError::InvalidTransition("completion subscription identity changed".into()));
                }
                return Ok(());
            }
            tx.execute(
                "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES (?,'profile',?,1,?)",
                rusqlite::params![PACKAGE, entry.key, serde_json::to_string(&entry)?],
            )?;
            tx.commit().map_err(StoreError::CommitUnknown)?;
            commits.topic(crate::CommitTopic::MessageCompletions);
            commits.metadata();
            Ok(())
        }).await
    }
    pub async fn has_message_completions(
        &self,
        owner: &str,
        session: &str,
        recipient: &str,
    ) -> Result<bool, StoreError> {
        self.require_open()?;
        let (owner, session, recipient) =
            (owner.to_owned(), session.to_owned(), recipient.to_owned());
        self.log
            .connection
            .read(move |db| has_message_completions(db, &owner, &session, &recipient))
            .await
    }
    pub async fn workers_with_message_completions(
        &self,
        owner: &str,
        sessions: Vec<String>,
        recipient: &str,
    ) -> Result<std::collections::BTreeSet<String>, StoreError> {
        self.require_open()?;
        if sessions.is_empty() {
            return Ok(std::collections::BTreeSet::new());
        }
        let (owner, recipient) = (owner.to_owned(), recipient.to_owned());
        self.log
            .connection
            .read(move |db| {
                let tx = rusqlite::Transaction::new_unchecked(
                    db,
                    rusqlite::TransactionBehavior::Deferred,
                )?;
                let mut matched = std::collections::BTreeSet::new();
                for session in sessions {
                    if has_message_completions(&tx, &owner, &session, &recipient)? {
                        matched.insert(session);
                    }
                }
                tx.commit()?;
                Ok(matched)
            })
            .await
    }
    /// Range scans read only outstanding subscriptions, bounded by count and bytes.
    pub async fn message_completions(
        &self,
        owner: &str,
        after: Option<&str>,
    ) -> Result<CompletionPage, StoreError> {
        self.scan_message_completions(owner_prefix(owner), after)
            .await
    }
    /// Range scan scoped to a single `(owner, session, recipient)` watch pair.
    pub async fn message_completions_for_recipient(
        &self,
        owner: &str,
        session: &str,
        recipient: &str,
        after: Option<&str>,
    ) -> Result<CompletionPage, StoreError> {
        self.scan_message_completions(recipient_prefix(owner, session, recipient), after)
            .await
    }
    async fn scan_message_completions(
        &self,
        prefix: String,
        after: Option<&str>,
    ) -> Result<CompletionPage, StoreError> {
        self.require_open()?;
        if after.is_some_and(|key| !key.starts_with(&prefix)) {
            return Err(StoreError::InvalidTransition(
                "foreign completion cursor".into(),
            ));
        }
        let lower = after.unwrap_or(&prefix).to_owned();
        let upper = format!("{prefix}g");
        self.log
            .connection
            .read(move |db| {
                let rows = db
                    .prepare_cached(
                        "WITH candidates AS (
                SELECT key, COALESCE(length(CAST(value_json AS BLOB)),0)+length(CAST(key AS BLOB))+128 AS bytes
                FROM plugin_data WHERE package_id=?1 AND scope_id='profile' AND key>?2 AND key<?3
                ORDER BY key LIMIT 64
            ), bounded AS (
                SELECT key, ROW_NUMBER() OVER (ORDER BY key) AS position,
                    SUM(bytes) OVER (ORDER BY key) AS total FROM candidates
            ) SELECT p.key, CASE WHEN typeof(p.value_json)='text' THEN p.value_json END
              FROM bounded b JOIN plugin_data p
              ON p.package_id=?1 AND p.scope_id='profile' AND p.key=b.key
              WHERE b.position=1 OR b.total<=?4 ORDER BY p.key",
                    )?
                    .query_map(
                        rusqlite::params![
                            PACKAGE,
                            lower,
                            upper,
                            maka_plugin_core::storage::MAX_PAGE_BYTES as i64
                        ],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                    )?
                    .collect::<Result<Vec<_>, _>>()?;
                let mut page = CompletionPage {
                    entries: Vec::new(),
                    invalid: Vec::new(),
                    last: None,
                };
                for (key, value) in rows {
                    page.last = Some(key.clone());
                    match value.map(|value| serde_json::from_str::<Completion>(&value)) {
                        Some(Ok(mut entry)) => {
                            entry.key = key;
                            page.entries.push(entry);
                        }
                        Some(Err(error)) => page.invalid.push((key, error.to_string())),
                        None => page.invalid.push((key, "null or non-text completion payload".into())),
                    }
                }
                Ok(page)
            })
            .await
    }
    pub async fn settle_message_completion(
        &self,
        owner: &str,
        key: &str,
        notification: Option<serde_json::Value>,
    ) -> Result<(), StoreError> {
        self.require_open()?;
        if !key.starts_with(&owner_prefix(owner)) {
            return Err(StoreError::InvalidTransition(
                "foreign completion key".into(),
            ));
        }
        let key = key.to_owned();
        let commits = self.log.commits.notice();
        self.log.connection.run(move |db| {
            let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
            let changed = if let Some(notification) = notification {
                let Some(mut entry) = read(&tx, &key)? else { return Ok(()); };
                match &entry.notification {
                    Some(previous) if *previous != notification => return Err(StoreError::InvalidTransition("completion notification identity changed".into())),
                    Some(_) => return Ok(()),
                    None => entry.notification = Some(notification),
                }
                tx.execute("UPDATE plugin_data SET value_json=?,revision=revision+1 WHERE package_id=? AND scope_id='profile' AND key=?",
                    rusqlite::params![serde_json::to_string(&entry)?, PACKAGE, key])?
            } else {
                tx.execute("DELETE FROM plugin_data WHERE package_id=? AND scope_id='profile' AND key=?",
                    rusqlite::params![PACKAGE, key])?
            };
            tx.commit().map_err(StoreError::CommitUnknown)?;
            if changed != 0 {
                commits.topic(crate::CommitTopic::MessageCompletions);
                commits.metadata();
            }
            Ok(())
        }).await
    }
}

pub struct RegisterCompletion {
    pub owner: String,
    pub session: String,
    pub message: String,
    pub recipient: String,
    pub request: serde_json::Value,
}
impl crate::writeback::Statement for RegisterCompletion {
    type Value = ();
    type Output = ();
    fn execute(&self, db: &Connection) -> Result<crate::writeback::Prepared<()>, StoreError> {
        for id in [&self.owner, &self.session, &self.message, &self.recipient] {
            crate::sessions::validate_id(id)?;
        }
        let entry = Completion {
            key: format!(
                "{}{}",
                recipient_prefix(&self.owner, &self.session, &self.recipient),
                hex::encode(&self.message)
            ),
            session_id: self.session.clone(),
            message_id: self.message.clone(),
            recipient: self.recipient.clone(),
            request: self.request.clone(),
            notification: None,
        };
        let changed = if let Some(existing) = read(db, &entry.key)? {
            if existing.request != entry.request {
                return Err(StoreError::InvalidTransition(
                    "completion subscription identity changed".into(),
                ));
            }
            false
        } else {
            db.execute("INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES (?,'profile',?,1,?)",
                rusqlite::params![PACKAGE, entry.key, serde_json::to_string(&entry)?])?;
            true
        };
        Ok(crate::writeback::Prepared {
            value: (),
            changed,
            notification: if changed {
                crate::writeback::Notification::METADATA
                    .with_topic(crate::CommitTopic::MessageCompletions)
            } else {
                crate::writeback::Notification::NONE
            },
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ROOT_MIGRATIONS;
    use crate::root::{RootNamespaces, RootOwner};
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
        let pair = keys[0].rsplit_once('/').unwrap().0;
        let numeric = format!("{pair}/000numeric");
        let blob = format!("{pair}/001blob");
        let null_fields = format!("{pair}/002null");
        let partial = format!("{pair}/003partial");
        let sql_null_a = format!("{pair}/004sqlnull_a");
        let sql_null_b = format!("{pair}/004sqlnull_b");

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
        // A BLOB whose bytes are valid JSON passes SQLite's json_valid CHECK but cannot be read
        // as TEXT, so both scan and quiescence must treat it as invalid.
        db.execute(
            "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
            rusqlite::params![
                blob,
                &br#"{"session_id":"s_worker","message_id":"ddd","recipient":"s_child","request":{},"notification":null}"#[..],
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
            rusqlite::params![null_fields, r#"{"recipient":null,"message_id":null}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,?)",
            rusqlite::params![partial, r#"{"recipient":"s_child","message_id":"eee"}"#],
        )
        .unwrap();
        for key in [&sql_null_a, &sql_null_b] {
            db.execute(
                "INSERT INTO plugin_data(package_id,scope_id,key,revision,value_json) VALUES ('maka.agent.completions','profile',?,1,NULL)",
                rusqlite::params![key],
            )
            .unwrap();
        }
        drop(db);

        let page = store.message_completions("s_", None).await.unwrap();
        assert_eq!(
            page.entries
                .iter()
                .map(|entry| entry.key.as_str())
                .collect::<Vec<_>>(),
            vec![keys[0].as_str(), keys[2].as_str()]
        );
        let invalid_keys = [
            &bad,
            &numeric,
            &blob,
            &null_fields,
            &partial,
            &sql_null_a,
            &sql_null_b,
        ];
        assert_eq!(page.invalid.len(), invalid_keys.len());
        for key in invalid_keys {
            assert!(
                page.invalid.iter().any(|(invalid, _)| invalid == key),
                "{key} must be reported invalid in the same page"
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
            any_message_completion(&db, "s_", "s_worker", |recipient, message| {
                Ok(recipient == "s_child" && message == "ccc")
            })
            .unwrap()
        );
        for ignored in ["bbb", "ddd", "eee"] {
            assert!(
                !any_message_completion(&db, "s_", "s_worker", |recipient, message| {
                    Ok(recipient == "s_child" && message == ignored)
                })
                .unwrap(),
                "invalid row with message_id={ignored} must not satisfy any_message_completion"
            );
        }
        drop(db);

        for key in invalid_keys.into_iter().chain([&keys[0], &keys[2]]) {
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

    #[tokio::test]
    async fn batch_sessions_and_worker_completions_queries_match_single_reads() {
        let temp = tempfile::tempdir().unwrap();
        let store = open_store(temp.path()).await;

        assert!(
            store
                .get_sessions::<serde_json::Value>(Vec::new())
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .workers_with_message_completions("s_", Vec::new(), "s_bot")
                .await
                .unwrap()
                .is_empty()
        );

        for id in ["s_active", "s_archived"] {
            store
                .create_session(
                    id,
                    id,
                    &json!({ "title": id, "parentSessionId": "s_bot" }),
                    1000,
                )
                .await
                .unwrap();
        }
        store
            .set_session_archived::<serde_json::Value>("s_archived", true, 1001)
            .await
            .unwrap();

        let batch = store
            .get_sessions::<serde_json::Value>(vec![
                "s_active".into(),
                "s_archived".into(),
                "s_missing".into(),
            ])
            .await
            .unwrap();
        assert_eq!(batch.len(), 2);
        assert!(!batch["s_active"].archived);
        assert!(batch["s_archived"].archived);
        assert!(!batch.contains_key("s_missing"));

        store
            .register_message_completion("s_", "s_active", "m1", "s_bot", json!({}))
            .await
            .unwrap();
        store
            .register_message_completion("s_", "s_other_recipient", "m2", "s_other", json!({}))
            .await
            .unwrap();

        let matched = store
            .workers_with_message_completions(
                "s_",
                vec![
                    "s_active".into(),
                    "s_archived".into(),
                    "s_other_recipient".into(),
                ],
                "s_bot",
            )
            .await
            .unwrap();
        assert_eq!(
            matched,
            std::collections::BTreeSet::from(["s_active".into()])
        );

        let namespace = maka_plugin_core::storage::Namespace::new(
            "test.live.scan",
            maka_plugin_core::scope::Scope::Profile,
        )
        .unwrap();
        let mut writes = Vec::new();
        for index in 0..70u32 {
            writes.push(maka_plugin_core::storage::Mutation {
                key: format!("watch/s_{index:03}"),
                expected_revision: None,
                data: maka_plugin_core::storage::Data::Present(json!({ "notified": null })),
            });
        }
        let records = store.plugin_data_batch(&namespace, writes).await.unwrap();
        let deletes: Vec<_> = records
            .into_iter()
            .take(68)
            .enumerate()
            .map(|(index, record)| maka_plugin_core::storage::Mutation {
                key: format!("watch/s_{index:03}"),
                expected_revision: Some(record.revision),
                data: maka_plugin_core::storage::Data::Deleted,
            })
            .collect();
        store.plugin_data_batch(&namespace, deletes).await.unwrap();

        // Full scan includes tombstones (requiring multiple pages past 64 tombstones).
        let raw_page = store
            .plugin_data_scan(
                &namespace,
                maka_plugin_core::storage::Scan {
                    prefix: "watch/".into(),
                    after: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(raw_page.entries.len(), 64);
        assert!(raw_page.next_after.is_some());

        // Live scan uses plugin_data_live_keys and returns only the 2 live entries in 1 page.
        let live_page = store
            .plugin_data_live_scan(
                &namespace,
                maka_plugin_core::storage::Scan {
                    prefix: "watch/".into(),
                    after: None,
                },
            )
            .await
            .unwrap();
        assert!(live_page.next_after.is_none());
        assert_eq!(
            live_page
                .entries
                .iter()
                .map(|entry| entry.key.as_str())
                .collect::<Vec<_>>(),
            vec!["watch/s_068", "watch/s_069"]
        );

        store.close().await.unwrap();
    }
}
