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

//! Owner-scoped discovery state. Dossier writes can share the scheduler's root transaction.
pub use maka_agent_facts::discovery::*;
use maka_agent_facts::durable::{RunOwner, UnixMillis};
use maka_event_log::{EventLog, RootStore};
use maka_event_log::{
    StoreError,
    connection::Query,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use maka_plugin_core::storage::{Data, Mutation, Namespace};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::sync::Arc;
use tokio::sync::watch;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DossierUpsert {
    pub topic_id: TopicId,
    #[schemars(required, with = "u64")]
    pub expected_revision: Option<u64>,
    /// Required on creation (expected_revision=0). Omit on updates to keep the existing stable topic title unless the core subject itself changed.
    #[serde(default)]
    pub title: String,
    pub signal: DossierSignal,
    pub priority_weight: f64,
    pub window_at: Option<UnixMillis>,
    pub summary_md: String,
    #[serde(default)]
    pub change_note: Option<String>,
    #[serde(default)]
    pub choices: Option<Vec<DossierChoice>>,
    /// On updates, existing evidence references are preserved and merged by path unless replace_artifacts is true.
    #[serde(default)]
    pub artifacts: Vec<DossierArtifact>,
    #[serde(default)]
    pub replace_artifacts: bool,
    /// Omission preserves existing bindings. An empty list explicitly unlinks them.
    pub linked_task_ids: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
pub struct DossierUpsertOutcome {
    pub topic_id: TopicId,
    pub revision: u64,
    pub material_change: bool,
    pub notified: bool,
}

#[derive(Clone)]
pub struct DiscoveryStore {
    root: Arc<RootStore>,
    data: DataWriter,
    owner: String,
    changed: watch::Sender<Option<DiscoveryInterrupt>>,
}

/// Freeze the quoted revision and consume its queue edit in the same transaction as the Run.
#[derive(Clone)]
pub(crate) struct DossierAdmission {
    topic: TopicId,
    revision: u64,
    mark_seen: bool,
    update: Option<Arc<crate::queue::PreparedEnqueue>>,
}
impl DossierAdmission {
    pub(crate) fn new(
        topic: TopicId,
        revision: u64,
        mark_seen: bool,
        update: Option<crate::queue::PreparedEnqueue>,
    ) -> Self {
        Self {
            topic,
            revision,
            mark_seen,
            update: update.map(Arc::new),
        }
    }
    pub(crate) fn admit(
        &self,
        c: &Connection,
        owner: &str,
        session: &str,
    ) -> Result<(), StoreError> {
        let actual = c.query_row(
            "SELECT revision FROM discovery_dossiers
             WHERE owner=?1 AND topic_id=?2 AND thread_session_id=?3",
            params![owner, self.topic.0, session],
            |row| unsigned(row, 0),
        )?;
        check_revision(self.revision, actual)?;
        if let Some(update) = &self.update {
            update.execute(c)?;
        }
        if !self.mark_seen {
            return Ok(());
        }
        require_dossier(c.execute(
            "UPDATE discovery_dossiers SET thread_seen_revision=?4
             WHERE owner=?1 AND topic_id=?2 AND thread_session_id=?3 AND thread_seen_revision<?4",
            params![owner, self.topic.0, session, sql_revision(actual)?],
        )?)?;
        Ok(())
    }
}
struct Read<F>(String, F);
impl<F, T> Query for Read<F>
where
    F: FnOnce(&Connection, &str) -> Result<T, StoreError> + Send + 'static,
    T: Send + 'static,
{
    type Output = T;
    fn execute(self, c: &Connection) -> Result<T, StoreError> {
        (self.1)(c, &self.0)
    }
}

#[derive(Serialize)]
#[serde(transparent)]
pub struct DiscoveryCommit<T> {
    pub result: T,
    #[serde(skip)]
    notice: Option<(
        watch::Sender<Option<DiscoveryInterrupt>>,
        Option<DiscoveryInterrupt>,
    )>,
}
impl<T> DiscoveryCommit<T> {
    pub fn publish(self) -> T {
        if let Some((changes, event)) = self.notice {
            changes.send_modify(|latest| {
                if event.is_some() {
                    *latest = event
                }
            });
        }
        self.result
    }
}

struct Write<F> {
    owner: String,
    changes: Option<watch::Sender<Option<DiscoveryInterrupt>>>,
    write: F,
}
impl<F, T> Statement for Write<F>
where
    F: Fn(&Connection, &str) -> Result<(T, bool, Option<DiscoveryInterrupt>), StoreError>
        + Send
        + 'static,
    T: Send + 'static,
{
    type Value = DiscoveryCommit<T>;
    type Output = T;
    fn execute(&self, c: &Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let before = c.total_changes();
        let (result, visible, event) = (self.write)(c, &self.owner)?;
        let changed = before != c.total_changes();
        Ok(Prepared {
            value: DiscoveryCommit {
                result,
                notice: self
                    .changes
                    .as_ref()
                    .filter(|_| changed && visible)
                    .map(|tx| (tx.clone(), event)),
            },
            changed,
            notification: Notification::NONE,
        })
    }
    fn committed(value: Self::Value) -> T {
        value.publish()
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error.underlying(),
            StoreError::RevisionConflict { .. } | StoreError::InvalidTransition(_)
        ) || matches!(error.underlying(), StoreError::Sqlite(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation))
    }
}

impl DiscoveryStore {
    pub fn new(root: Arc<RootStore>, owner: &RunOwner) -> Result<Self, StoreError> {
        Ok(Self {
            data: root.data_writer()?,
            root,
            owner: serde_json::to_string(owner)?,
            changed: watch::channel(None).0,
        })
    }
    pub fn subscribe(&self) -> watch::Receiver<Option<DiscoveryInterrupt>> {
        self.changed.subscribe()
    }
    async fn read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Connection, &str) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.data.query(Read(self.owner.clone(), read)).await
    }
    fn mutation<T: Send + 'static, F>(
        &self,
        visible: bool,
        write: F,
    ) -> impl Statement<Value = DiscoveryCommit<T>, Output = T> + use<T, F>
    where
        F: Fn(&Connection, &str) -> Result<T, StoreError> + Send + 'static,
    {
        Write {
            owner: self.owner.clone(),
            changes: visible.then(|| self.changed.clone()),
            write: move |c: &Connection, owner: &str| Ok((write(c, owner)?, visible, None)),
        }
    }

    pub fn upsert_statement(
        &self,
        input: DossierUpsert,
        reason: Option<String>,
        source: Option<serde_json::Value>,
        at: UnixMillis,
    ) -> impl Statement<Value = DiscoveryCommit<DossierUpsertOutcome>, Output = DossierUpsertOutcome>
    + use<> {
        Write {
            owner: self.owner.clone(),
            changes: Some(self.changed.clone()),
            write: move |c: &Connection, owner: &str| {
                let (mut outcome, visible) = upsert(c, owner, &input, source.as_ref(), at)?;
                let event = match &reason {
                    Some(reason) => notify(
                        c,
                        owner,
                        &outcome.topic_id,
                        outcome.revision,
                        reason.clone(),
                        at,
                    )?,
                    None => None,
                };
                outcome.notified = event.is_some();
                Ok((outcome, visible || event.is_some(), event))
            },
        }
    }
    #[cfg(test)]
    async fn upsert_dossier(
        &self,
        input: DossierUpsert,
        at: UnixMillis,
    ) -> Result<DossierUpsertOutcome, StoreError> {
        self.data
            .write(self.upsert_statement(input, None, None, at))
            .await
    }
    pub async fn list_dossiers(&self) -> Result<Vec<DossierSummary>, StoreError> {
        self.read(list).await
    }
    pub async fn latest_interrupt(&self) -> Result<Option<DiscoveryInterrupt>, StoreError> {
        self.read(|c, owner| {
            Ok(c.query_row(
                "SELECT topic_id,last_notified_revision,last_interrupt_reason,last_interrupt_at
             FROM discovery_dossiers WHERE owner=?1 AND last_interrupt_at IS NOT NULL
             ORDER BY last_interrupt_at DESC,topic_id LIMIT 1",
                [owner],
                |row| {
                    Ok(DiscoveryInterrupt {
                        topic_id: TopicId(row.get(0)?),
                        revision: unsigned(row, 1)?,
                        reason: row.get(2)?,
                        at: UnixMillis(row.get(3)?),
                    })
                },
            )
            .optional()?)
        })
        .await
    }
    pub async fn dossiers(&self) -> Result<Dossiers, StoreError> {
        self.read(|c, owner| {
            Ok(Dossiers {
                dossiers: list(c, owner)?,
                notifications_enabled: enabled(c, owner)?,
            })
        })
        .await
    }
    pub async fn get_dossier(&self, topic: TopicId) -> Result<Option<DossierRecord>, StoreError> {
        self.read(move |c, owner| get(c, owner, &topic)).await
    }
    pub async fn detail(&self, topic: TopicId) -> Result<Option<DossierDetail>, StoreError> {
        self.read(move |c, owner| {
            get(c, owner, &topic)?
                .map(|dossier| {
                    Ok(DossierDetail {
                        revisions: read_revisions(c, owner, &topic)?,
                        dossier,
                    })
                })
                .transpose()
        })
        .await
    }
    pub fn touch_statement(
        &self,
        topics: Vec<TopicId>,
        at: UnixMillis,
    ) -> impl Statement<Value = DiscoveryCommit<()>, Output = ()> + use<> {
        self.mutation(false, move |c, owner| {
            let mut stmt = c.prepare_cached(TOUCH)?;
            for topic in &topics {
                require_dossier(stmt.execute(params![owner, topic.0, at.0])?)?;
            }
            Ok(())
        })
    }
    #[cfg(test)]
    async fn touch_dossier_checked(
        &self,
        topic: TopicId,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        self.data.write(self.touch_statement(vec![topic], at)).await
    }
    pub fn mute_statement(
        &self,
        topic: TopicId,
        muted: bool,
        at: UnixMillis,
    ) -> impl Statement<Value = DiscoveryCommit<()>, Output = ()> + use<> {
        self.mutation(true, move |c, owner| {
            let changed = c.execute(
                "UPDATE discovery_dossiers SET muted=?3, updated_at=max(updated_at,?4)
                 WHERE owner=?1 AND topic_id=?2 AND muted!=?3",
                params![owner, topic.0, muted, at.0],
            )?;
            if changed == 0 {
                let exists: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM discovery_dossiers WHERE owner=? AND topic_id=?)",
                    params![owner, topic.0],
                    |row| row.get(0),
                )?;
                if !exists {
                    return Err(crate::store::invalid("discovery_topic_missing"));
                }
            }
            Ok(())
        })
    }
    #[cfg(test)]
    async fn set_dossier_muted(
        &self,
        topic: TopicId,
        muted: bool,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        self.data.write(self.mute_statement(topic, muted, at)).await
    }
    pub fn resolve_statement(
        &self,
        topic: TopicId,
        expected: u64,
        resolved: bool,
        at: UnixMillis,
    ) -> impl Statement<Value = DiscoveryCommit<()>, Output = ()> + use<> {
        self.mutation(true, move |c, owner| {
            let mut head = current_revision(c, owner, &topic, expected)?;
            if (head.signal == DossierSignal::Done) == resolved {
                return Ok(());
            }
            let next = if resolved {
                DossierSignal::Done
            } else {
                c.query_row(
                    "SELECT coalesce(previous_signal,'yellow') FROM discovery_dossiers
                     WHERE owner=?1 AND topic_id=?2",
                    params![owner, topic.0],
                    |row| vocabulary(row, 0),
                )?
            };
            advance(c, owner, &topic, &mut head, next, at)
        })
    }
    pub fn choose_statement(
        &self,
        topic: TopicId,
        revision: u64,
        key: String,
        resolve: Option<bool>,
        at: UnixMillis,
    ) -> impl Statement<Value = DiscoveryCommit<()>, Output = ()> + use<> {
        self.mutation(true, move |c, owner| {
            let key = choice_key(&key)?;
            let mut head = current_revision(c, owner, &topic, revision)?;
            let choice = head
                .choices
                .iter()
                .find(|choice| choice.key == key)
                .ok_or_else(|| crate::store::invalid("unknown dossier choice key"))?;
            if resolve.is_some_and(|requested| requested != choice.resolves) {
                return Err(crate::store::invalid("dossier choice resolution mismatch"));
            }
            let next = if choice.resolves {
                DossierSignal::Done
            } else {
                head.signal
            };
            head.chosen_key = Some(key.to_owned());
            head.chosen_at = Some(at);
            advance(c, owner, &topic, &mut head, next, at)
        })
    }
    pub async fn source_workspace<T: DeserializeOwned + Send + 'static>(
        &self,
        topic: TopicId,
    ) -> Result<Option<T>, StoreError> {
        self.read(move |c, owner| {
            let text: Option<String> = c.query_row(
                "SELECT workspace_json FROM discovery_dossiers WHERE owner=? AND topic_id=?",
                params![owner, topic.0],
                |r| r.get(0),
            )?;
            Ok(text.map(|text| serde_json::from_str(&text)).transpose()?)
        })
        .await
    }
    pub async fn thread_context(
        &self,
        topic: TopicId,
        session: String,
    ) -> Result<(u64, Option<DossierRevision>), StoreError> {
        self.read(move |c, owner| {
            let (current, seen) = c.query_row(
                "SELECT revision, thread_seen_revision FROM discovery_dossiers
                 WHERE owner=? AND topic_id=? AND thread_session_id=?",
                params![owner, topic.0, session],
                |row| Ok((unsigned(row, 0)?, unsigned(row, 1)?)),
            )?;
            let update = (current > seen)
                .then(|| latest_revision(c, owner, &topic))
                .transpose()?;
            Ok((current, update))
        })
        .await
    }
    pub async fn read_thread_dossier(
        &self,
        topic: TopicId,
        caller: crate::CallerFence,
    ) -> Result<DossierDetail, StoreError> {
        self.read(move |c, owner| {
            if caller.status(c)? != crate::CallerStatus::Current {
                return Err(crate::store::invalid("discovery_thread_unavailable"));
            }
            let dossier = get(c, owner, &topic)?
                .filter(|r| r.thread_session_id.as_ref() == Some(&caller.execution.session_id))
                .ok_or_else(|| crate::store::invalid("discovery_thread_unavailable"))?;
            Ok(DossierDetail {
                dossier,
                revisions: read_revisions(c, owner, &topic)?,
            })
        })
        .await
    }
    pub fn bound_thread(
        &self,
        c: &Connection,
        topic: &TopicId,
    ) -> Result<Option<String>, StoreError> {
        Ok(c.query_row(
            "SELECT thread_session_id FROM discovery_dossiers WHERE owner=? AND topic_id=?",
            params![self.owner, topic.0],
            |row| row.get(0),
        )?)
    }
    pub fn bind_thread_statement(
        &self,
        topic: TopicId,
        session: String,
        at: UnixMillis,
    ) -> impl Statement<Value = DiscoveryCommit<String>, Output = String> + use<> {
        self.mutation(true, move |c, owner| {
            c.execute(
                "UPDATE discovery_dossiers SET thread_session_id=?3, thread_seen_revision=0, updated_at=max(updated_at,?4)
                 WHERE owner=?1 AND topic_id=?2 AND thread_session_id IS NULL",
                params![owner, topic.0, session, at.0],
            )?;
            Ok(c.query_row(
                "SELECT thread_session_id FROM discovery_dossiers WHERE owner=?1 AND topic_id=?2",
                params![owner, topic.0],
                |row| row.get(0),
            )?)
        })
    }
    pub fn preferences_statement(
        &self,
        enabled: bool,
    ) -> impl Statement<Value = DiscoveryCommit<()>, Output = ()> + use<> {
        let store = self.clone();
        self.mutation(true, move |c, owner| {
            let namespace = preferences_namespace();
            let prior = EventLog::read_plugin_data_in_transaction(c, &namespace, owner)?;
            if preference_value(prior.as_ref())? == enabled {
                return Ok(());
            }
            store
                .root
                .prepare_plugin_data_statement(
                    &namespace,
                    vec![Mutation {
                        key: owner.to_owned(),
                        expected_revision: prior.map(|record| record.revision),
                        data: Data::Present(serde_json::Value::Bool(enabled)),
                    }],
                    &store.data,
                )?
                .execute(c)?;
            Ok(())
        })
    }
}

const TOUCH: &str = "UPDATE discovery_dossiers SET last_checked_at=max(last_checked_at,?3) WHERE owner=?1 AND topic_id=?2";

fn require_dossier(rows: usize) -> Result<(), StoreError> {
    if rows == 0 {
        Err(crate::store::invalid("discovery_topic_missing"))
    } else {
        Ok(())
    }
}
fn preferences_namespace() -> Namespace {
    Namespace::new(
        "maka.agent.discovery.notifications",
        maka_plugin_core::scope::Scope::Profile,
    )
    .expect("built-in namespace")
}
fn preference_value(
    record: Option<&maka_plugin_core::storage::Record>,
) -> Result<bool, StoreError> {
    record
        .and_then(|r| r.data.value())
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map(|v| v.unwrap_or(true))
        .map_err(Into::into)
}
fn enabled(c: &Connection, owner: &str) -> Result<bool, StoreError> {
    preference_value(
        EventLog::read_plugin_data_in_transaction(c, &preferences_namespace(), owner)?.as_ref(),
    )
}
fn notify(
    c: &Connection,
    owner: &str,
    topic: &TopicId,
    revision: u64,
    reason: String,
    at: UnixMillis,
) -> Result<Option<DiscoveryInterrupt>, StoreError> {
    if reason.trim().is_empty() {
        return Err(crate::store::invalid("interrupt reason is required"));
    }
    if !enabled(c, owner)? {
        return Ok(None);
    }
    let changed = c.execute(
        "UPDATE discovery_dossiers SET last_notified_revision=?3, last_interrupt_reason=?4,
         last_interrupt_at=?5, updated_at=max(updated_at,?5)
         WHERE owner=?1 AND topic_id=?2 AND revision=?3 AND last_notified_revision<?3 AND muted=0",
        params![owner, topic.0, sql_revision(revision)?, reason, at.0],
    )?;
    Ok((changed != 0).then(|| DiscoveryInterrupt {
        topic_id: topic.clone(),
        revision,
        reason,
        at,
    }))
}

fn json<T: DeserializeOwned>(r: &Row<'_>, col: usize) -> rusqlite::Result<T> {
    serde_json::from_slice(r.get_ref(col)?.as_bytes()?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn vocabulary<T: DeserializeOwned>(r: &Row<'_>, col: usize) -> rusqlite::Result<T> {
    T::deserialize(
        serde::de::value::StrDeserializer::<serde::de::value::Error>::new(
            r.get_ref(col)?.as_str()?,
        ),
    )
    .map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn unsigned(r: &Row<'_>, col: usize) -> rusqlite::Result<u64> {
    let value: i64 = r.get(col)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(col, value))
}
fn sql_revision(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| crate::store::invalid("discovery revision out of range"))
}
fn optional_time(r: &Row<'_>, col: usize) -> rusqlite::Result<Option<UnixMillis>> {
    Ok(r.get::<_, Option<i64>>(col)?.map(UnixMillis))
}
fn get(c: &Connection, owner: &str, topic: &TopicId) -> Result<Option<DossierRecord>, StoreError> {
    Ok(c.query_row(
        "SELECT topic_id, title, signal, priority_weight, window_at, revision, summary_md,
                artifacts_json, linked_task_ids_json, thread_session_id, muted, last_checked_at,
                last_material_change_at, last_notified_revision, last_interrupt_reason,
                last_interrupt_at, created_at, updated_at
         FROM discovery_dossiers WHERE owner=?1 AND topic_id=?2",
        params![owner, topic.0],
        |row| {
            Ok(DossierRecord {
                topic_id: TopicId(row.get(0)?),
                title: row.get(1)?,
                signal: vocabulary(row, 2)?,
                priority_weight: row.get(3)?,
                window_at: optional_time(row, 4)?,
                revision: unsigned(row, 5)?,
                summary_md: row.get(6)?,
                artifacts: json(row, 7)?,
                linked_task_ids: json(row, 8)?,
                thread_session_id: row.get(9)?,
                muted: row.get(10)?,
                last_checked_at: UnixMillis(row.get(11)?),
                last_material_change_at: UnixMillis(row.get(12)?),
                last_notified_revision: unsigned(row, 13)?,
                last_interrupt_reason: row.get(14)?,
                last_interrupt_at: optional_time(row, 15)?,
                created_at: UnixMillis(row.get(16)?),
                updated_at: UnixMillis(row.get(17)?),
            })
        },
    )
    .optional()?)
}
fn list(c: &Connection, owner: &str) -> Result<Vec<DossierSummary>, StoreError> {
    // Each signal is an ordered range of the priority index, including its topic-id tie breaker.
    let mut stmt=c.prepare_cached("SELECT topic_id,title,window_at,revision,last_material_change_at,muted,json_array_length(artifacts_json),
               last_notified_revision,last_interrupt_reason,last_interrupt_at
        FROM discovery_dossiers WHERE owner=?1 AND signal=?2 ORDER BY priority_weight DESC,last_material_change_at DESC,topic_id")?;
    let mut result = Vec::new();
    for signal in [
        DossierSignal::Red,
        DossierSignal::Yellow,
        DossierSignal::Green,
        DossierSignal::Done,
    ] {
        let rows = stmt.query_map(params![owner, signal.as_str()], |r| {
            Ok(DossierSummary {
                topic_id: TopicId(r.get(0)?),
                title: r.get(1)?,
                signal,
                window_at: optional_time(r, 2)?,
                revision: unsigned(r, 3)?,
                last_material_change_at: UnixMillis(r.get(4)?),
                muted: r.get(5)?,
                artifact_count: unsigned(r, 6)?,
                last_notified_revision: unsigned(r, 7)?,
                last_interrupt_reason: r.get(8)?,
                last_interrupt_at: optional_time(r, 9)?,
            })
        })?;
        for row in rows {
            result.push(row?);
        }
    }
    Ok(result)
}

const HISTORY_LIMIT: i64 = 20;
const REVISION_FIELDS: &str = "revision, at, title, signal, summary_md, change_note, artifacts_json, choices_json, chosen_key, chosen_at";

fn revision_row(r: &Row<'_>) -> rusqlite::Result<DossierRevision> {
    Ok(DossierRevision {
        revision: unsigned(r, 0)?,
        at: UnixMillis(r.get(1)?),
        title: r.get(2)?,
        signal: vocabulary(r, 3)?,
        summary_md: r.get(4)?,
        change_note: r.get(5)?,
        artifacts: json(r, 6)?,
        choices: json(r, 7)?,
        chosen_key: r.get(8)?,
        chosen_at: optional_time(r, 9)?,
    })
}
fn read_revisions(
    c: &Connection,
    owner: &str,
    topic: &TopicId,
) -> Result<Vec<DossierRevision>, StoreError> {
    let mut revisions = c.prepare_cached(&format!(
        "SELECT {REVISION_FIELDS} FROM discovery_dossier_revisions
         WHERE owner=? AND topic_id=? ORDER BY revision"
    ))?;
    Ok(revisions
        .query_map(params![owner, topic.0], revision_row)?
        .collect::<Result<_, _>>()?)
}
fn latest_revision(
    c: &Connection,
    owner: &str,
    topic: &TopicId,
) -> Result<DossierRevision, StoreError> {
    Ok(c.query_row(
        &format!(
            "SELECT {REVISION_FIELDS} FROM discovery_dossier_revisions
                  WHERE owner=? AND topic_id=? ORDER BY revision DESC LIMIT 1"
        ),
        params![owner, topic.0],
        revision_row,
    )?)
}
fn check_revision(expected: u64, actual: u64) -> Result<(), StoreError> {
    if actual != expected {
        return Err(StoreError::RevisionConflict {
            expected: expected.to_string(),
            actual: actual.to_string(),
        });
    }
    Ok(())
}
fn current_revision(
    c: &Connection,
    owner: &str,
    topic: &TopicId,
    expected: u64,
) -> Result<DossierRevision, StoreError> {
    let head = latest_revision(c, owner, topic)?;
    check_revision(expected, head.revision)?;
    Ok(head)
}
fn append_revision(
    c: &Connection,
    owner: &str,
    topic: &TopicId,
    head: &DossierRevision,
) -> Result<(), StoreError> {
    let rev = sql_revision(head.revision)?;
    c.execute(
        "INSERT INTO discovery_dossier_revisions(
            owner, topic_id, revision, at, signal, title, summary_md, change_note,
            artifacts_json, choices_json, chosen_key, chosen_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            owner,
            topic.0,
            rev,
            head.at.0,
            head.signal.as_str(),
            head.title,
            head.summary_md,
            head.change_note,
            serde_json::to_string(&head.artifacts)?,
            serde_json::to_string(&head.choices)?,
            head.chosen_key,
            head.chosen_at.map(|at| at.0),
        ],
    )?;
    if rev > HISTORY_LIMIT {
        c.execute(
            "DELETE FROM discovery_dossier_revisions WHERE owner=? AND topic_id=? AND revision<=?",
            params![owner, topic.0, rev - HISTORY_LIMIT],
        )?;
    }
    Ok(())
}
fn advance(
    c: &Connection,
    owner: &str,
    topic: &TopicId,
    head: &mut DossierRevision,
    next: DossierSignal,
    at: UnixMillis,
) -> Result<(), StoreError> {
    let changed = c.execute(
        "UPDATE discovery_dossiers SET
             previous_signal=CASE WHEN ?3!='done' THEN NULL WHEN signal!='done' THEN signal ELSE previous_signal END,
             signal=?3, revision=revision+1, updated_at=max(updated_at,?4),
             last_material_change_at=max(last_material_change_at,?4)
         WHERE owner=?1 AND topic_id=?2 AND revision=?5",
        params![owner, topic.0, next.as_str(), at.0, sql_revision(head.revision)?],
    )?;
    require_dossier(changed)?;
    head.revision += 1;
    head.at = at;
    head.signal = next;
    head.change_note = None;
    append_revision(c, owner, topic, head)
}
fn choice_key(key: &str) -> Result<&str, StoreError> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 16 || key.chars().any(char::is_control) {
        return Err(crate::store::invalid("invalid dossier choice key"));
    }
    Ok(trimmed)
}
fn sanitize_choices(mut choices: Vec<DossierChoice>) -> Result<Vec<DossierChoice>, StoreError> {
    if choices.len() > 4 {
        return Err(crate::store::invalid(
            "at most four dossier choices are allowed",
        ));
    }
    let mut keys = std::collections::BTreeSet::new();
    for choice in &mut choices {
        choice.key = choice_key(&choice.key)?.to_owned();
        if !keys.insert(choice.key.clone()) {
            return Err(crate::store::invalid("duplicate dossier choice key"));
        }
        choice.label = choice.label.trim().to_owned();
        choice.detail = choice.detail.trim().to_owned();
        choice.instruction = choice.instruction.trim().to_owned();
        if choice.label.is_empty() || choice.instruction.is_empty() {
            return Err(crate::store::invalid("invalid dossier choice"));
        }
    }
    Ok(choices)
}
fn merge_artifacts(
    existing: Vec<DossierArtifact>,
    incoming: Vec<DossierArtifact>,
    replace: bool,
) -> Vec<DossierArtifact> {
    if replace {
        return incoming;
    }
    let mut merged = existing;
    for artifact in incoming {
        if let Some(slot) = merged.iter_mut().find(|item| item.path == artifact.path) {
            *slot = artifact;
        } else {
            merged.push(artifact);
        }
    }
    merged
}

fn upsert(
    c: &Connection,
    owner: &str,
    input: &DossierUpsert,
    source: Option<&serde_json::Value>,
    at: UnixMillis,
) -> Result<(DossierUpsertOutcome, bool), StoreError> {
    let topic = &input.topic_id;
    let title = input.title.trim();
    if topic.0.trim().is_empty()
        || input.title.chars().any(char::is_control)
        || title.chars().count() > 256
        || input.summary_md.trim().is_empty()
        || !input.priority_weight.is_finite()
    {
        return Err(crate::store::invalid("invalid discovery dossier"));
    }
    let stored = get(c, owner, topic)?;
    let old = stored.as_ref();
    let previous = old.map_or(0, |r| r.revision);
    if let Some(expected) = input.expected_revision {
        check_revision(expected, previous)?;
    }
    let title = if title.is_empty() {
        old.map(|r| r.title.as_str())
            .ok_or_else(|| crate::store::invalid("discovery dossier title required"))?
    } else {
        title
    };
    let head = old.map(|_| latest_revision(c, owner, topic)).transpose()?;
    let choices = match &input.choices {
        Some(choices) => sanitize_choices(choices.clone())?,
        None => head.as_ref().map(|r| r.choices.clone()).unwrap_or_default(),
    };
    let artifacts = merge_artifacts(
        old.map(|r| r.artifacts.clone()).unwrap_or_default(),
        input.artifacts.clone(),
        input.replace_artifacts,
    );
    let mut links = input
        .linked_task_ids
        .clone()
        .unwrap_or_else(|| old.map(|r| r.linked_task_ids.clone()).unwrap_or_default());
    links.sort_unstable();
    links.dedup();
    let change_note = input
        .change_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let changed = old.is_none_or(|r| {
        r.title != title
            || r.signal != input.signal
            || r.window_at != input.window_at
            || r.summary_md != input.summary_md
            || r.artifacts != artifacts
            || r.linked_task_ids != links
    }) || head.as_ref().is_some_and(|h| {
        h.choices != choices || change_note.is_some() && h.change_note.as_deref() != change_note
    });
    let reweighted = old.is_some_and(|r| r.priority_weight != input.priority_weight);
    let revision = previous + u64::from(changed);
    let workspace = source.map(serde_json::to_string).transpose()?;
    if changed {
        c.execute(
            "INSERT INTO discovery_dossiers(owner,topic_id,title,signal,priority_weight,window_at,summary_md,artifacts_json,linked_task_ids_json,revision,last_checked_at,last_material_change_at,created_at,updated_at,workspace_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?11,?11,?11,?12)
             ON CONFLICT(owner,topic_id) DO UPDATE SET title=excluded.title,
               workspace_json=coalesce(discovery_dossiers.workspace_json,excluded.workspace_json),
               previous_signal=CASE WHEN excluded.signal!='done' THEN NULL WHEN signal!='done' THEN signal ELSE previous_signal END,
               signal=excluded.signal,priority_weight=excluded.priority_weight,window_at=excluded.window_at,summary_md=excluded.summary_md,
               artifacts_json=excluded.artifacts_json,linked_task_ids_json=excluded.linked_task_ids_json,revision=excluded.revision,
               last_checked_at=max(last_checked_at,?11),last_material_change_at=max(last_material_change_at,?11),updated_at=max(updated_at,?11)",
            params![owner,topic.0,title,input.signal.as_str(),input.priority_weight,input.window_at.map(|t|t.0),input.summary_md,serde_json::to_string(&artifacts)?,
                serde_json::to_string(&links)?,sql_revision(revision)?,at.0,workspace])?;
        append_revision(
            c,
            owner,
            topic,
            &DossierRevision {
                revision,
                at,
                title: title.into(),
                signal: input.signal,
                summary_md: input.summary_md.clone(),
                change_note: change_note.map(str::to_owned),
                artifacts,
                choices,
                chosen_key: None,
                chosen_at: None,
            },
        )?;
    } else {
        c.execute(
            "UPDATE discovery_dossiers SET
                 workspace_json=coalesce(workspace_json,?5),
                 updated_at=CASE WHEN priority_weight!=?3 THEN max(updated_at,?4) ELSE updated_at END,
                 priority_weight=?3, last_checked_at=max(last_checked_at,?4)
             WHERE owner=?1 AND topic_id=?2",
            params![owner, topic.0, input.priority_weight, at.0, workspace],
        )?;
    }
    Ok((
        DossierUpsertOutcome {
            topic_id: topic.clone(),
            revision,
            material_change: changed,
            notified: false,
        },
        changed || reweighted,
    ))
}
