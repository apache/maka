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

#[derive(Serialize, Deserialize)]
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
        "SELECT CASE WHEN json_valid(value_json)
                     THEN CASE WHEN json_type(value_json, '$.recipient')='text'
                               THEN value_json->>'$.recipient' END END,
                CASE WHEN json_valid(value_json)
                     THEN CASE WHEN json_type(value_json, '$.message_id')='text'
                               THEN value_json->>'$.message_id' END END
         FROM plugin_data WHERE package_id=? AND scope_id='profile' AND key>=? AND key<?",
    )?;
    let mut rows = statement.query(rusqlite::params![PACKAGE, prefix, upper])?;
    while let Some(row) = rows.next()? {
        let (Some(recipient), Some(message)) = (
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
        ) else {
            continue;
        };
        if matches(&recipient, &message)? {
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
                SELECT key, length(CAST(value_json AS BLOB))+length(CAST(key AS BLOB))+128 AS bytes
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
                        None => page.invalid.push((key, "null completion payload".into())),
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
