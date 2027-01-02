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

mod remote;

use super::wake::{Report, WATCH_PREFIX, Watch, watch_key};
use super::*;
use crate::owner::{cross_root as roots, send::NativeMutation};
use maka_agent_api::contract::cross_root::{WorkSnapshot, WorkUpdate};
use maka_agent_facts::durable::{FactId, RunId, Terminal};
use maka_agent_facts::message::WorkUserProgress;
use maka_agent_state::cross_root::{Inbox, Outgoing, WorkRoute, WorkTarget};
use maka_agent_state::session_catalog::SessionProgress;
use maka_event_log::{
    CommitTopic, StoreError as RootError,
    root_store::DataWriter,
    writeback::{Notification, Prepared, Statement},
};
use serde_json::json;
use std::collections::BTreeSet;

const ITEMS: &str = "work_item/";
const CURSORS: &str = "cursor/";

impl AppendBakaOutbox {
    pub(super) fn check_handoff(
        &self,
        db: &rusqlite::Connection,
        card: &BakaHandoff,
    ) -> Result<(), RootError> {
        let remote_key = card.root_id.as_ref().map(|root| {
            WorkMemberRef {
                root_id: root.clone(),
                session_id: card.session_id.clone(),
            }
            .qualified_id()
        });
        let key = remote_key.as_deref().unwrap_or(&card.session_id);
        let (_, watch) = self.read_optional::<Watch>(db, &watch_key(key))?;
        let direct = watch.filter(|watch| watch.mode == WorkMode::Direct);
        let active = match (&card.root_id, direct) {
            (Some(root), Some(watch)) => watch.remote.is_some_and(|work| {
                let member = work.snapshot.member;
                work.manager_session_id == self.session
                    && member.root_id == *root
                    && member.session_id == card.session_id
                    && !member.archived
            }),
            (None, Some(watch)) if watch.remote.is_none() => {
                maka_event_log::sessions::read_visible_session::<serde::de::IgnoredAny>(db, key)?
                    .is_some_and(|session| !session.archived)
            }
            _ => false,
        };
        if !active {
            return Err(RootError::InvalidTransition(format!(
                "handoff.sessionId '{key}' must refer to an active managed Agent session in direct mode"
            )));
        }
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkItemRecord {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    mode: WorkMode,
    status_override: Option<WorkItemOverride>,
    members: BTreeSet<WorkMemberRef>,
    choice_ids: BTreeMap<String, ChoiceRef>,
    muted_needs_you: bool,
    #[serde(default)]
    created_at: u64,
    updated_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChoiceRef {
    source: WorkMemberRef,
    sequence: u64,
}

impl WorkItemRecord {
    fn project(
        self,
        members: Vec<WorkMember>,
        pending: bool,
        open_choices: Vec<BakaOpenChoice>,
    ) -> WorkItem {
        let needs_you = members.iter().any(|m| m.waiting || m.failed)
            || !open_choices.is_empty()
            || self.status_override.is_some();
        let bucket = if needs_you && !self.muted_needs_you {
            WorkBucket::NeedsYou
        } else if pending || members.iter().any(|m| m.working) {
            WorkBucket::InProgress
        } else {
            WorkBucket::Done
        };
        let updated_at = members
            .iter()
            .map(|m| m.updated_at)
            .fold(self.updated_at, u64::max);
        WorkItem {
            id: self.id,
            title: self.title.unwrap_or_else(|| members[0].title.clone()),
            mode: self.mode,
            bucket,
            members,
            status_override: self.status_override,
            open_choices,
            muted_needs_you: self.muted_needs_you,
            updated_at,
        }
    }
}

impl Baka {
    pub(super) async fn detach_mutations(
        &self,
        worker: &str,
        revision: Option<u64>,
        item_id: Option<&str>,
    ) -> Result<Vec<Mutation>, StoreError> {
        let mut changes = vec![Mutation {
            key: watch_key(worker),
            expected_revision: revision,
            data: Data::Deleted,
        }];
        if let Some(id) = item_id {
            let key = format!("{ITEMS}{id}");
            let (rev, item) = self.read::<WorkItemRecord>(&key).await?;
            let Some(mut item) = item else {
                return Ok(changes);
            };
            let owner = self
                .owner
                .get()
                .and_then(Weak::upgrade)
                .ok_or(StoreError::Retired)?;
            let target = owner
                .work_member(None, worker)
                .map_err(StoreError::Unavailable)?;
            if item.created_at == 0 && item.members.len() > 1 && item.members.contains(&target) {
                item.created_at = owner
                    .earliest_member_created_at(&item.members, None)
                    .await
                    .map_err(StoreError::Unavailable)?
                    .unwrap_or_else(now);
            }
            item.members.remove(&target);
            item.updated_at = now();
            changes.push(if item.members.is_empty() {
                Mutation {
                    key,
                    expected_revision: rev,
                    data: Data::Deleted,
                }
            } else {
                Self::mutation(key, rev, &item)?
            });
        }
        Ok(changes)
    }

    async fn records<T: serde::de::DeserializeOwned>(
        &self,
        prefix: &str,
    ) -> Result<BTreeMap<String, (Option<u64>, T)>, String> {
        self.scan(prefix)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(key, revision, value)| Ok((key, (revision, value.map_err(|e| e.to_string())?))))
            .collect()
    }
}

impl Owner {
    pub(in crate::owner) fn work_member(
        &self,
        root: Option<String>,
        session: &str,
    ) -> Result<WorkMemberRef, String> {
        let (root, session_id) = roots::session_target(root, session)?;
        roots::validate_id(&session_id)?;
        Ok(WorkMemberRef {
            root_id: root.unwrap_or_else(|| self.data_source.state_domain.clone()),
            session_id,
        })
    }

    // Published local watches use watch/<sessionId>.
    pub(in crate::owner) fn member_key(&self, member: &WorkMemberRef) -> String {
        if member.root_id == self.data_source.state_domain {
            member.session_id.clone()
        } else {
            member.qualified_id()
        }
    }

    fn work_id(&self, id: &str) -> Result<String, String> {
        if id.starts_with("work_") {
            Ok(id.into())
        } else {
            Ok(self.work_member(None, id)?.qualified_id())
        }
    }

    async fn work_watches(&self) -> Result<BTreeMap<WorkMemberRef, (Option<u64>, Watch)>, String> {
        self.baka
            .records::<Watch>(WATCH_PREFIX)
            .await?
            .into_iter()
            .map(|(key, entry)| Ok((self.work_member(None, &key)?, entry)))
            .collect()
    }

    pub(crate) async fn baka_work_session_ids(&self) -> Result<Vec<String>, String> {
        Ok(self
            .baka
            .watches()
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|(id, ..)| !id.starts_with("maka://root/"))
            .map(|(id, ..)| id)
            .collect())
    }

    pub(super) async fn settle_worker(
        &self,
        manager: &str,
        worker: &str,
        revision: Option<u64>,
        mut watch: Watch,
        mark_read: Option<(String, RunId)>,
    ) -> Result<(), String> {
        let mut write = self.work_write()?;
        watch.report = Report::Idle;
        if let Some((session, run)) = mark_read {
            if let Some(remote) = &watch.remote {
                let operation = self.mark_remote_worker_read(
                    &self.work_member(None, worker)?,
                    manager,
                    remote.binding_id,
                    run,
                )?;
                write.outgoing.push(operation);
            } else {
                write.mark_read = Some((session, run));
            }
        }
        write.put(watch_key(worker), revision, &watch)?;
        match write.writer.clone().write(write).await {
            Ok(()) => Ok(()),
            Err(error) if is_watch_revision_conflict(&error) => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(super) async fn forget_work(
        &self,
        worker: &str,
        revision: Option<u64>,
        watch: &Watch,
        archived: bool,
    ) -> Result<(), String> {
        let mut write = self.work_write()?;
        if archived && watch.belongs_in_chats() {
            write.promote_chats.push(worker.into());
        }
        write.mutations = self
            .baka
            .detach_mutations(worker, revision, watch.work_item_id.as_deref())
            .await
            .map_err(|e| e.to_string())?;
        write
            .writer
            .clone()
            .write(write)
            .await
            .map_err(|e| e.to_string())
    }

    pub(crate) async fn baka_work_items(&self) -> Result<BakaWorkItems, String> {
        self.baka_work_items_with_open_choices(None).await
    }

    pub(in crate::owner) async fn baka_work_items_with_open_choices(
        &self,
        preloaded_open_choices: Option<&[BakaOpenChoice]>,
    ) -> Result<BakaWorkItems, String> {
        self.baka.load().await.map_err(|e| e.to_string())?;
        let session_id = self
            .active_baka_session(self.baka.session().as_deref())
            .await?;
        let Some(baka) = session_id.as_deref().filter(|_| self.settings.baka) else {
            return Ok(BakaWorkItems {
                session_id: None,
                items: vec![],
            });
        };
        let watches = self.work_watches().await?;
        let mut records = self.baka.records::<WorkItemRecord>(ITEMS).await?;
        let local = watches
            .keys()
            .filter(|r| r.root_id == self.data_source.state_domain)
            .map(|r| r.session_id.clone())
            .collect();
        let mut sessions: BTreeMap<_, _> = self
            .canonical_catalog()?
            .progress(local)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|p| (p.record.metadata.id.clone(), p))
            .collect();
        let mut members = BTreeMap::<String, (bool, Option<u64>, Vec<WorkMember>)>::new();
        for (reference, (_, watch)) in &watches {
            let (started, finished, member_created_at, member) = if let Some(remote) = &watch.remote
            {
                (
                    remote.snapshot.run.is_some(),
                    remote.snapshot.terminal.as_ref().and(remote.snapshot.run),
                    (watch.created_at != 0).then_some(watch.created_at),
                    remote.snapshot.member.clone(),
                )
            } else {
                let Some(progress) = sessions.remove(&reference.session_id) else {
                    continue;
                };
                let record = progress.record;
                let waiting =
                    record.status.blocked || record.status.pending_interaction_since.is_some();
                let preview = record.last_message.as_ref().and_then(|m| m.preview.clone());
                let started = record.status.latest.is_some();
                let finished = record
                    .status
                    .latest
                    .as_ref()
                    .and_then(|r| r.terminal.as_ref().map(|_| r.run));
                let session = crate::service::summary(self, record)?;
                (
                    started,
                    finished,
                    (session.created_at != 0).then_some(session.created_at),
                    WorkMember {
                        root_id: reference.root_id.clone(),
                        session_id: session.id,
                        title: session.title,
                        adopted: watch.adopted,
                        archived: session.archived,
                        working: progress.queued || session.activity == SessionActivity::Working,
                        waiting,
                        failed: session.last_run_terminal == Some(Terminal::Failed),
                        preview,
                        updated_at: session.updated_at,
                    },
                )
            };
            let id = watch
                .work_item_id
                .clone()
                .unwrap_or_else(|| reference.qualified_id());
            if watch.work_item_id.is_none() {
                records.insert(
                    id.clone(),
                    (
                        None,
                        WorkItemRecord {
                            id: id.clone(),
                            mode: watch.mode,
                            ..Default::default()
                        },
                    ),
                );
            }
            let (pending, created_at, group) = members.entry(id).or_default();
            *pending |= !member.archived
                && (!watch.reviews.is_empty()
                    || !watch.reviewing.is_empty()
                    || watch.mode == WorkMode::Delegated
                        && match finished {
                            Some(run) => !watch.is_settled(run),
                            None => started && !watch.adopted,
                        });
            if let Some(ts) = member_created_at {
                *created_at = Some(created_at.map_or(ts, |current| current.min(ts)));
            }
            group.push(member);
        }

        let mut choices = BTreeMap::<String, Vec<BakaOpenChoice>>::new();
        let mut linked = BTreeMap::<(u64, &str), Vec<&String>>::new();
        for (id, (_, item)) in &records {
            for (choice, link) in &item.choice_ids {
                if link.source.root_id == self.data_source.state_domain
                    && link.source.session_id == baka
                {
                    linked.entry((link.sequence, choice)).or_default().push(id);
                }
            }
        }
        if !linked.is_empty() {
            let loaded;
            let cards: &[BakaOpenChoice] = match preloaded_open_choices {
                Some(cards) => cards,
                None => {
                    loaded = self
                        .baka
                        .read_open_choices(baka)
                        .await
                        .map_err(|e| e.to_string())?;
                    &loaded
                }
            };
            for card in cards {
                let Some(targets) = linked.get(&(card.sequence, card.choices.id.as_str())) else {
                    continue;
                };
                for &id in targets {
                    choices.entry(id.clone()).or_default().push(card.clone());
                }
            }
        }
        let mut items = Vec::new();
        for (id, (_, record)) in records {
            let (pending, member_created_at, group) = members.remove(&id).unwrap_or_default();
            if group.is_empty() && !record.members.is_empty() {
                continue;
            }
            let stable_created_at = if record.created_at != 0 {
                record.created_at
            } else {
                member_created_at.unwrap_or(0)
            };
            let item = record.project(group, pending, choices.remove(&id).unwrap_or_default());
            items.push((stable_created_at, item));
        }
        fn sort_key(created_at: u64, item: &WorkItem) -> (u8, std::cmp::Reverse<u64>, &str) {
            let (bucket_rank, primary) = match item.bucket {
                WorkBucket::NeedsYou => (0, item.updated_at),
                WorkBucket::InProgress => (1, created_at),
                WorkBucket::Done => (2, item.updated_at),
            };
            (bucket_rank, std::cmp::Reverse(primary), item.id.as_str())
        }
        items.sort_by(|(a_created, a), (b_created, b)| {
            sort_key(*a_created, a).cmp(&sort_key(*b_created, b))
        });
        let items = items.into_iter().map(|(_, item)| item).collect();
        Ok(BakaWorkItems { session_id, items })
    }
}

fn is_watch_revision_conflict(error: &RootError) -> bool {
    match error {
        RootError::Shared(cause) | RootError::StatementRejected { cause, .. } => {
            is_watch_revision_conflict(cause)
        }
        RootError::RevisionConflict { .. } => true,
        _ => false,
    }
}

pub(in crate::owner) struct WorkWrite {
    baka: Arc<Baka>,
    writer: DataWriter,
    mutations: Vec<Mutation>,
    outgoing: Vec<Outgoing>,
    choices_index: Option<(String, u64)>,
    manager: Option<String>,
    adopt_local: Option<String>,
    promote_chats: Vec<String>,
    catalog_changed: bool,
    mark_read: Option<(String, RunId)>,
    owner: maka_agent_facts::durable::RunOwner,
}

impl Statement for WorkWrite {
    type Value = ();
    type Output = ();
    fn execute(&self, db: &rusqlite::Connection) -> Result<Prepared<()>, RootError> {
        if let Some(manager) = &self.manager {
            let current = self
                .baka
                .storage
                .read_in_transaction(db, RECORD_KEY, &self.writer)?
                .map(Registration::from_record)
                .transpose()?
                .and_then(|r| r.session);
            if current.as_ref() != Some(manager)
                || maka_event_log::sessions::read_visible_session::<serde::de::IgnoredAny>(
                    db, manager,
                )?
                .is_none_or(|session| session.archived)
            {
                return Err(RootError::SessionNotFound);
            }
        }
        if let Some(worker) = &self.adopt_local {
            WorkRoute::ensure_unbound(db, worker)?;
        }
        if let Some((key, expected)) = &self.choices_index {
            let actual = self
                .baka
                .storage
                .read_in_transaction(db, key, &self.writer)?
                .map(|entry| entry.revision);
            if actual != Some(*expected) {
                return Err(RootError::RevisionConflict {
                    expected: expected.to_string(),
                    actual: format!("{actual:?}"),
                });
            }
        }
        if self.mutations.is_empty() {
            return Ok(Prepared {
                value: (),
                changed: false,
                notification: Notification::NONE,
            });
        }
        for operation in &self.outgoing {
            operation.insert(db, &self.owner, None)?;
        }
        let mut mutations = self.mutations.clone();
        for id in &self.promote_chats {
            let key = format!("chat/{id}");
            if self
                .baka
                .storage
                .read_in_transaction(db, &key, &self.writer)?
                .is_none()
            {
                mutations.push(Mutation {
                    key,
                    expected_revision: None,
                    data: Data::Present(json!(true)),
                });
            }
        }
        let result = self
            .baka
            .storage
            .prepare_statement(mutations, &self.writer)?
            .execute(db)?;
        let mut changed = result.changed;
        let mut notification = result.notification.with_topic(CommitTopic::BakaWatches);
        if self.catalog_changed || !self.promote_chats.is_empty() || self.adopt_local.is_some() {
            db.execute(
                "UPDATE agent_catalog_revision SET revision=revision+1 WHERE singleton=1",
                [],
            )?;
            notification = notification.combine(Notification::METADATA);
        }
        if let Some((worker, run)) = &self.mark_read
            && maka_agent_state::session_catalog::mark_worker_run_read_in_tx(db, worker, *run)?
        {
            changed = true;
            notification =
                notification.combine(Notification::METADATA.with_sessions([worker.clone()]));
        }
        Ok(Prepared {
            value: (),
            changed,
            notification,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(error: &RootError) -> bool {
        WorkTarget::is_rejection(error)
            || matches!(
                error.underlying(),
                RootError::SessionNotFound | RootError::RevisionConflict { .. }
            )
    }
}

impl WorkWrite {
    fn put(&mut self, key: String, rev: Option<u64>, value: &impl Serialize) -> Result<(), String> {
        self.mutations
            .push(Baka::mutation(key, rev, value).map_err(|e| e.to_string())?);
        Ok(())
    }
    fn delete(&mut self, key: String, rev: Option<u64>) {
        self.mutations.push(Mutation {
            key,
            expected_revision: rev,
            data: Data::Deleted,
        });
    }
}

#[derive(Default)]
struct WorkSelection {
    revision: Option<u64>,
    item: WorkItemRecord,
    virtual_watch: Option<(Option<u64>, Watch)>,
}

impl Owner {
    fn work_write(&self) -> Result<WorkWrite, String> {
        Ok(self.work_write_for(self.store.data_writer().map_err(|e| e.to_string())?))
    }

    fn work_write_for(&self, writer: DataWriter) -> WorkWrite {
        WorkWrite {
            baka: self.baka.clone(),
            writer,
            mutations: vec![],
            outgoing: vec![],
            choices_index: None,
            manager: None,
            adopt_local: None,
            promote_chats: Vec::new(),
            catalog_changed: false,
            mark_read: None,
            owner: self.run_owner(),
        }
    }

    pub(in crate::owner) fn retire_baka_work(
        &self,
        db: &rusqlite::Connection,
        manager: &str,
        writer: &DataWriter,
    ) -> Result<Prepared<()>, RootError> {
        let mut write = self.work_write_for(writer.clone());
        // Enumerate on the archive connection so a concurrently committed watch
        // cannot escape the reset between a preflight scan and this write.
        for prefix in [
            WATCH_PREFIX,
            ITEMS,
            CURSORS,
            remote::CREATIONS,
            remote::ADOPTIONS,
        ] {
            let mut after = None;
            loop {
                let page = self.baka.storage.live_scan_in_transaction(
                    db,
                    Scan {
                        prefix: prefix.into(),
                        after,
                    },
                    writer,
                )?;
                for entry in page.entries {
                    if let Data::Present(value) = entry.record.data {
                        let id = &entry.key[prefix.len()..];
                        if prefix == WATCH_PREFIX {
                            let watch = serde_json::from_value::<Watch>(value)?;
                            if watch.remote.is_some() {
                                let worker = self
                                    .work_member(None, id)
                                    .map_err(RootError::InvalidTransition)?;
                                self.stage_unbind(&mut write, manager, &worker, &watch)
                                    .map_err(RootError::InvalidTransition)?;
                            } else if watch.belongs_in_chats() {
                                write.promote_chats.push(id.to_owned());
                            } else {
                                maka_agent_state::session_catalog::mark_archived_worker_read_in_tx(
                                    db, id,
                                )?;
                            }
                        } else if prefix == remote::ADOPTIONS {
                            let intent = serde_json::from_value::<remote::BindingIntent>(value)?;
                            let worker = self
                                .work_member(None, id)
                                .map_err(RootError::InvalidTransition)?;
                            self.retire_binding(&mut write, manager, &worker, intent.binding)
                                .map_err(RootError::InvalidTransition)?;
                        }
                    }
                    write.delete(entry.key, Some(entry.record.revision));
                }
                let Some(next) = page.next_after else {
                    break;
                };
                after = Some(next);
            }
        }
        write.execute(db)
    }

    async fn work_session(&self, id: &str) -> Result<SessionProgress, String> {
        self.canonical_catalog()?
            .progress(vec![id.to_owned()])
            .await
            .map_err(|e| e.to_string())?
            .pop()
            .ok_or_else(|| "agent_session_unavailable".into())
    }

    async fn earliest_member_created_at(
        &self,
        members: &BTreeSet<WorkMemberRef>,
        watches: Option<&[(&WorkMemberRef, Option<u64>, Watch)]>,
    ) -> Result<Option<u64>, String> {
        let mut earliest: Option<u64> = None;
        let mut local = Vec::new();
        for member in members {
            if member.root_id == self.data_source.state_domain {
                local.push(member.session_id.clone());
                continue;
            }
            let created_at = match watches {
                Some(loaded) => loaded
                    .iter()
                    .find(|(w, ..)| *w == member)
                    .map(|(.., watch)| watch.created_at)
                    .unwrap_or(0),
                None => self
                    .baka
                    .read::<Watch>(&watch_key(&self.member_key(member)))
                    .await
                    .map_err(|e| e.to_string())?
                    .1
                    .map_or(0, |watch| watch.created_at),
            };
            if created_at != 0 {
                earliest = Some(earliest.map_or(created_at, |cur| cur.min(created_at)));
            }
        }
        if !local.is_empty() {
            for progress in self
                .canonical_catalog()?
                .progress(local)
                .await
                .map_err(|e| e.to_string())?
            {
                let created_at = progress.record.metadata.created_at;
                if created_at != 0 {
                    earliest = Some(earliest.map_or(created_at, |cur| cur.min(created_at)));
                }
            }
        }
        Ok(earliest)
    }

    async fn work_watch(&self, member: &WorkMemberRef) -> Result<(Option<u64>, Watch), String> {
        let (rev, watch) = self
            .baka
            .read(&watch_key(&self.member_key(member)))
            .await
            .map_err(|e| e.to_string())?;
        Ok((rev, watch.ok_or("baka_worker_not_managed")?))
    }

    async fn work_record(&self, id: &str) -> Result<WorkSelection, String> {
        let (rev, item) = self
            .baka
            .read::<WorkItemRecord>(&format!("{ITEMS}{id}"))
            .await
            .map_err(|e| e.to_string())?;
        if let Some(item) = item {
            return Ok(WorkSelection {
                revision: rev,
                item,
                virtual_watch: None,
            });
        }
        let member = self.work_member(None, id)?;
        let (watch_rev, watch) = self.work_watch(&member).await?;
        if watch.work_item_id.is_some() {
            return Err("baka_worker_already_grouped".into());
        }
        Ok(WorkSelection {
            revision: rev,
            item: WorkItemRecord {
                id: id.into(),
                mode: watch.mode,
                members: BTreeSet::from([member]),
                created_at: watch.created_at,
                ..Default::default()
            },
            virtual_watch: Some((watch_rev, watch)),
        })
    }

    async fn selected_watch(
        &self,
        worker: &WorkMemberRef,
        selection: &mut WorkSelection,
    ) -> Result<(Option<u64>, Watch), String> {
        if worker.qualified_id() == selection.item.id
            && let Some(watch) = selection.virtual_watch.take()
        {
            return Ok(watch);
        }
        self.work_watch(worker).await
    }

    fn stage_detach(
        &self,
        write: &mut WorkWrite,
        manager: &str,
        member: &WorkMemberRef,
        watch: &Watch,
    ) -> Result<(), String> {
        if watch.remote.is_some() {
            return self.stage_unbind(write, manager, member, watch);
        }
        write.promote_chats.push(member.session_id.clone());
        Ok(())
    }

    async fn detach_item(
        &self,
        manager: &str,
        id: &str,
        write: &mut WorkWrite,
    ) -> Result<(), String> {
        let mut selection = self.work_record(id).await?;
        let explicit = selection.virtual_watch.is_none();
        for member in std::mem::take(&mut selection.item.members) {
            let (rev, watch) = self.selected_watch(&member, &mut selection).await?;
            if watch.work_item_id.as_deref() != explicit.then_some(id) {
                return Err("baka_work_conflict".into());
            }
            self.stage_detach(write, manager, &member, &watch)?;
            write.delete(watch_key(&self.member_key(&member)), rev);
        }
        if explicit {
            write.delete(format!("{ITEMS}{id}"), selection.revision);
        }
        Ok(())
    }

    pub(super) async fn group_work(
        &self,
        group: WorkGroup,
        baka: &str,
    ) -> Result<(String, WorkWrite), String> {
        let mut write = self.work_write()?;
        let mut selection = match group.id {
            Some(id) => self.work_record(&self.work_id(&id)?).await?,
            None => WorkSelection {
                item: WorkItemRecord {
                    id: format!("work_{}", Uuid::new_v4().simple()),
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        let members = std::mem::take(&mut selection.item.members);
        let ids = group
            .member_session_ids
            .into_iter()
            .map(|id| self.work_member(None, &id))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let mut watches = Vec::new();
        for worker in members.union(&ids) {
            let (rev, watch) = self.selected_watch(worker, &mut selection).await?;
            if let Some(id) = &watch.work_item_id
                && id != &selection.item.id
            {
                if *id != worker.qualified_id() {
                    return Err(format!(
                        "worker {} already belongs to another item",
                        worker.qualified_id()
                    ));
                }
                let (rev, _) = self
                    .baka
                    .read::<WorkItemRecord>(&format!("{ITEMS}{id}"))
                    .await
                    .map_err(|e| e.to_string())?;
                write.delete(format!("{ITEMS}{id}"), rev);
            }
            if ids.contains(worker) && watch.mode == WorkMode::Direct {
                selection.item.mode = WorkMode::Direct;
            }
            watches.push((worker, rev, watch));
        }
        let WorkSelection {
            mut item,
            mut revision,
            ..
        } = selection;
        let title = group.title.trim();
        if title.is_empty() {
            return Err("baka_work_title_required".into());
        }
        item.title = Some(title.to_owned());
        if item.created_at == 0 {
            let source_members = if members.is_empty() { &ids } else { &members };
            item.created_at = self
                .earliest_member_created_at(source_members, Some(&watches))
                .await?
                .unwrap_or_else(now);
        }
        if !item.id.starts_with("work_") {
            if revision.is_some() {
                write.delete(format!("{ITEMS}{}", item.id), revision.take());
            }
            item.id = format!("work_{}", Uuid::new_v4().simple());
        }
        for (worker, rev, mut watch) in watches {
            watch.work_item_id = ids.contains(worker).then(|| item.id.clone());
            if watch.work_item_id.is_some() {
                watch.set_mode(item.mode, &mut write);
            }
            write.put(watch_key(&self.member_key(worker)), rev, &watch)?;
        }
        item.members = ids;
        item.choice_ids.clear();
        if !group.choice_ids.is_empty() {
            let open = self.open_baka_choices(baka).await?;
            for id in group.choice_ids {
                let choice = open
                    .iter()
                    .find(|card| card.choices.id == id)
                    .ok_or("baka_choice_not_open")?;
                item.choice_ids.insert(
                    id,
                    ChoiceRef {
                        source: self.work_member(None, baka)?,
                        sequence: choice.sequence,
                    },
                );
            }
        }
        item.status_override = if group.blocked {
            Some(WorkItemOverride::Blocked)
        } else if item.members.is_empty() {
            Some(WorkItemOverride::Proposed)
        } else {
            None
        };
        item.updated_at = now();
        write.put(format!("{ITEMS}{}", item.id), revision, &item)?;
        Ok((item.id, write))
    }

    pub(in crate::owner) async fn require_work_baka(&self) -> Result<String, String> {
        self.baka.load().await.map_err(|e| e.to_string())?;
        self.active_baka_session(self.baka.session().as_deref())
            .await?
            .filter(|_| self.settings.baka)
            .ok_or_else(|| "baka_session_unavailable".into())
    }

    pub(crate) async fn change_baka_work_item(
        self: &Arc<Self>,
        change: BakaWorkChange,
        operation: Uuid,
    ) -> Result<NativeMutation<BakaWorkChanged>, String> {
        let manager = self.require_work_baka().await?;
        let mut write = self.work_write()?;
        let id = match change {
            BakaWorkChange::Adopt {
                root_id,
                session_id,
                mode,
            } => {
                let member = self.work_member(root_id, &session_id)?;
                let key = watch_key(&self.member_key(&member));
                let (rev, existing) = self
                    .baka
                    .read::<Watch>(&key)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(watch) = existing {
                    return Ok(NativeMutation::Returned(BakaWorkChanged {
                        id: watch.work_item_id.unwrap_or_else(|| member.qualified_id()),
                    }));
                }
                if member.root_id == self.data_source.state_domain {
                    let progress = self.work_session(&member.session_id).await?;
                    if progress.record.is_room
                        || progress.record.metadata.archived
                        || self.baka.is_or_was(&member.session_id).await?
                    {
                        return Err("baka_ordinary_session_required".into());
                    }
                    let cursor = Cursor::baseline(&progress);
                    write.manager = Some(manager.clone());
                    write.adopt_local = Some(member.session_id.clone());
                    self.stage_watch(
                        &mut write,
                        &member,
                        rev,
                        Watch::adopted(mode, cursor.finished, progress.record.metadata.created_at),
                        cursor,
                    )
                    .await?;
                } else {
                    let binding = self
                        .begin_remote_adoption(&manager, &member, operation, mode)
                        .await?;
                    let snapshot = self
                        .bind_remote_worker(&member, &manager, binding, operation)
                        .await?;
                    self.register_remote_creation(&manager, binding, snapshot)
                        .await?;
                    return Ok(NativeMutation::Returned(BakaWorkChanged {
                        id: member.qualified_id(),
                    }));
                }
                member.qualified_id()
            }
            BakaWorkChange::Detach {
                root_id,
                session_id,
            } => {
                let member = self.work_member(root_id, &session_id)?;
                let (rev, watch) = self.work_watch(&member).await?;
                self.stage_detach(&mut write, &manager, &member, &watch)?;
                write.mutations.extend(
                    self.baka
                        .detach_mutations(
                            &self.member_key(&member),
                            rev,
                            watch.work_item_id.as_deref(),
                        )
                        .await
                        .map_err(|e| e.to_string())?,
                );
                member.qualified_id()
            }
            BakaWorkChange::DetachItem { id } => {
                let id = self.work_id(&id)?;
                self.detach_item(&manager, &id, &mut write).await?;
                id
            }
            BakaWorkChange::SetMode { id, mode } => {
                let id = self.work_id(&id)?;
                let mut selection = self.work_record(&id).await?;
                let explicit = selection.virtual_watch.is_none();
                let members = std::mem::take(&mut selection.item.members);
                let latest =
                    if selection.item.mode == WorkMode::Direct && mode == WorkMode::Delegated {
                        let local = members
                            .iter()
                            .filter(|worker| worker.root_id == self.data_source.state_domain)
                            .map(|worker| worker.session_id.clone())
                            .collect();
                        self.durable
                            .latest_runs(local)
                            .await
                            .map_err(|e| e.to_string())?
                    } else {
                        BTreeMap::new()
                    };
                for worker in &members {
                    let (revision, mut watch) = self.selected_watch(worker, &mut selection).await?;
                    if watch.mode == WorkMode::Direct && mode == WorkMode::Delegated {
                        watch.notified = if let Some(remote) = &watch.remote {
                            let snapshot = &remote.snapshot;
                            snapshot.terminal.as_ref().and(snapshot.run)
                        } else {
                            latest
                                .get(&worker.session_id)
                                .and_then(|r| r.terminal.as_ref().map(|_| r.run))
                        };
                    }
                    watch.set_mode(mode, &mut write);
                    write.put(watch_key(&self.member_key(worker)), revision, &watch)?;
                }
                if explicit {
                    let WorkSelection {
                        mut item,
                        revision: rev,
                        ..
                    } = selection;
                    item.members = members;
                    item.mode = mode;
                    item.updated_at = now();
                    write.put(format!("{ITEMS}{id}"), rev, &item)?;
                }
                id
            }
            BakaWorkChange::MuteNeedsYou { id, muted } => {
                let id = self.work_id(&id)?;
                let WorkSelection {
                    mut item,
                    revision: rev,
                    virtual_watch,
                } = self.work_record(&id).await?;
                item.muted_needs_you = muted;
                item.updated_at = now();
                if let Some((revision, mut watch)) = virtual_watch {
                    watch.work_item_id = Some(id.clone());
                    write.put(
                        watch_key(&self.member_key(&self.work_member(None, &id)?)),
                        revision,
                        &watch,
                    )?;
                }
                write.put(format!("{ITEMS}{id}"), rev, &item)?;
                id
            }
        };
        let value = BakaWorkChanged { id };
        let change = write.writer.clone().prepare(write);
        Ok(NativeMutation::Commit { value, change })
    }
}

#[tokio::test]
async fn work_items_follow_session_renames_until_group_work_names_them() {
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai};

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    let opened = fx.mutate("openBaka", json!({})).await;
    let baka = opened["sessionId"].as_str().unwrap();
    let change = "changeBakaWorkItem";
    let session = fx.create_session_with_tools("draft", &[]).await;
    fx.mutate(change, json!({"kind":"adopt","sessionId":session}))
        .await;

    let rename = async |title: &str, expected: &str| {
        let current = fx.query("observe", json!({"sessionId":session})).await;
        let result = fx
            .mutate(
                "metadata",
                json!({
                    "sessionId":session, "expectedRevision":current["session"]["revision"],
                    "title":title, "labels":[],
                }),
            )
            .await;
        assert_eq!(result["kind"], "committed", "{result}");
        let snapshot = fx.query("bakaWorkItems", json!({})).await;
        let items = snapshot["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{snapshot}");
        let member = items[0]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|member| member["sessionId"] == session)
            .unwrap();
        assert_eq!(member["title"], title);
        assert_eq!(items[0]["title"], expected);
    };
    fx.mutate(
        change,
        json!({"kind":"mute_needs_you","id":session,"muted":true}),
    )
    .await;
    rename("review", "review").await;
    let writer = fx.owner.store.data_writer().unwrap();
    let group = async |id, member_session_ids| {
        let (id, write) = fx
            .owner
            .group_work(
                WorkGroup {
                    id,
                    title: "  Release  ".into(),
                    member_session_ids,
                    choice_ids: vec![],
                    blocked: false,
                },
                baka,
            )
            .await
            .unwrap();
        writer.write(write).await.unwrap();
        id
    };
    let id = group(None, vec![session.clone()]).await;
    rename("final review", "Release").await;
    let other = fx.create_session_with_tools("docs", &[]).await;
    fx.mutate(change, json!({"kind":"adopt","sessionId":other}))
        .await;
    group(Some(id), vec![session.clone(), other]).await;
    rename("approved", "Release").await;
    fx.shutdown().await;
}

#[cfg(test)]
mod tests;

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    // Admitted local queue revision or remote binding version.
    queue_revision: u64,
    finished: Option<RunId>,
    mode: Option<WorkMode>,
    item: Option<(String, u64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<PendingRemote>,
}

impl Cursor {
    fn baseline(progress: &SessionProgress) -> Self {
        Self {
            queue_revision: progress.queue_revision,
            finished: progress
                .record
                .status
                .latest
                .as_ref()
                .filter(|r| r.terminal.is_some())
                .map(|r| r.run),
            ..Default::default()
        }
    }
}

#[derive(Default, Serialize, Deserialize, PartialEq, Eq)]
struct PendingRemote {
    user: WorkUserProgress,
    finished: Option<(Terminal, Option<String>)>,
}

impl PendingRemote {
    fn record(
        &mut self,
        user: Option<&WorkUserProgress>,
        terminal: Option<&Terminal>,
        summary: Option<&str>,
    ) {
        if let Some(user) = user {
            self.user.append(&user.preview, user.turns);
        }
        if let Some(result) = terminal {
            self.finished = Some((result.clone(), summary.map(preview)));
        }
    }

    fn project(self, delta: &mut Value) {
        if self.user.turns > 0 {
            delta["turns"] = self.user.turns.into();
            delta["user"] = self.user.preview.into();
        }
        if let Some((result, summary)) = self.finished {
            delta["result"] = json!(result);
            if let Some(summary) = summary {
                delta["summary"] = summary.into();
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RemoteWork {
    pub(super) binding_id: Uuid,
    pub(super) manager_session_id: String,
    pub(super) snapshot: WorkSnapshot,
    version: u64,
}

impl Watch {
    fn belongs_in_chats(&self) -> bool {
        self.adopted || self.mode == WorkMode::Direct
    }

    fn set_mode(&mut self, mode: WorkMode, write: &mut WorkWrite) {
        if mode == WorkMode::Direct {
            self.reviews.clear();
            self.reviewing.clear();
            self.report = Report::Idle;
        }
        if self.mode != mode {
            write.catalog_changed |= !self.adopted && self.remote.is_none();
            // A later return to Delegated must not restore a pre-takeover publication grant.
            self.delivery_epoch = Some(Uuid::new_v4());
            self.mode = mode;
        }
    }

    pub(super) fn adopted(mode: WorkMode, notified: Option<RunId>, created_at: u64) -> Self {
        Self {
            mode,
            adopted: true,
            delivery_epoch: Some(Uuid::new_v4()),
            notified,
            created_at,
            ..Default::default()
        }
    }

    pub(super) fn initial_mutations(
        self,
        worker: &str,
        root: &str,
    ) -> Result<Vec<Mutation>, StoreError> {
        let id = WorkMemberRef {
            root_id: root.into(),
            session_id: worker.into(),
        }
        .qualified_id();
        let cursor = Cursor {
            mode: (!self.adopted).then_some(self.mode),
            ..Default::default()
        };
        Ok(vec![
            Baka::mutation(watch_key(worker), None, &self)?,
            Baka::mutation(format!("{CURSORS}{id}"), None, &cursor)?,
        ])
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
struct ChoiceCursor {
    revision: u64,
    baseline: Option<FactId>,
}

impl Owner {
    async fn choice_delta(
        &self,
        session: &str,
        write: &mut WorkWrite,
    ) -> Result<Option<String>, String> {
        let (Some(revision), items) = self
            .baka
            .open_choices_index(session)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let key = format!("outbox/{session}/projected_choices");
        let (rev, previous) = self
            .baka
            .read::<ChoiceCursor>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if previous.is_none() && revision == 1 && items.is_empty() {
            return Ok(None);
        }
        let baseline = self
            .durable
            .session_history(self.run_owner(), session.into())
            .latest_compaction_id()
            .await
            .map_err(|e| e.to_string())?;
        let current = ChoiceCursor { revision, baseline };
        if previous.as_ref() == Some(&current) {
            return Ok(None);
        }
        write.choices_index = Some((open_choices_key(session), revision));
        write.put(key, rev, &current)?;
        Ok(Some(format_open_choices(&items)))
    }

    pub(in crate::owner) async fn work_facts_for_admission(
        &self,
        session: &str,
        request: &maka_agent_state::queue::PreparedRequest,
    ) -> Result<Option<(String, WorkWrite)>, String> {
        let base = self.work_facts_delta(session).await?;
        if !matches!(
            request.spec.trigger,
            maka_agent_facts::durable::Trigger::Message { .. }
        ) {
            return Ok(base);
        }
        self.with_delivered_answers(session, Some(request), base)
            .await
    }

    pub(in crate::owner) async fn with_delivered_answers(
        &self,
        session: &str,
        request: Option<&maka_agent_state::queue::PreparedRequest>,
        base: Option<(String, WorkWrite)>,
    ) -> Result<Option<(String, WorkWrite)>, String> {
        // Sequence-padded keys make a single live page sufficient. Leave the
        // remaining records for subsequent inputs, even across a restart.
        let pending = self
            .baka
            .storage
            .live_scan(Scan {
                prefix: format!("{}{session}/", delivery::PENDING),
                after: None,
            })
            .await
            .map_err(|e| e.to_string())?;
        if pending.entries.is_empty() {
            return Ok(base);
        }
        if let Some(request) = request {
            let bytes = self
                .durable
                .queue()
                .content(session.into(), request.id.clone(), request.source.clone())
                .await
                .map_err(|e| e.to_string())?;
            let origin: RootSourceMessage =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            if origin.from_channel || origin.message.origin.is_some() {
                return Ok(base);
            }
        }
        let (mut text, mut write) = match base {
            Some(pair) => pair,
            None => (String::new(), self.work_write()?),
        };
        let mut delivered = vec![];
        let mut inline_bytes: usize = 16 * 1024;
        for entry in pending.entries.into_iter().take(32) {
            let sequence = entry
                .record
                .data
                .value()
                .and_then(|v| v.as_u64())
                .ok_or("Invalid published worker sequence")?;
            let message = self
                .baka
                .outbox_message(session, sequence)
                .await?
                .ok_or("Missing published worker answer")?;
            let source = message
                .worker_result
                .ok_or("Missing worker answer origin")?;
            let mut item = json!({
                "alreadyDelivered": true,
                "sequence": sequence,
                "replyToMessageId": message.reply_to_message_id,
                "worker": source,
                "read": {"sessionId": session, "view":"source","messageId":message.message_id},
            });
            item["trace"] = if source.root_id != self.data_source.state_domain {
                let path = maka_agent_facts::read::ResourceAddress::Session {
                    session_id: source.session_id.clone(),
                    through: Some(source.through),
                    before: None,
                }
                .format_qualified(&source.root_id)?;
                json!({"tool":"Read","input":{"path":path}})
            } else {
                json!({"tool":"SessionRead","input":{
                    "sessionId":source.session_id,
                    "row":{"position":source.row,"through":source.through}
                }})
            };
            if let Some(left) = inline_bytes.checked_sub(message.text.len()) {
                inline_bytes = left;
                item["text"] = message.text.into();
            }
            delivered.push(item);
            write.delete(entry.key, Some(entry.record.revision));
        }
        let json = serde_json::to_string(&delivered)
            .map_err(|e| e.to_string())?
            .replace('<', "\\u003c");
        text.push_str(&format!(
            "\n<delivered_worker_answers>\n{json}\n</delivered_worker_answers>"
        ));
        Ok(Some((text, write)))
    }

    pub(in crate::owner) async fn work_facts_delta(
        &self,
        session: &str,
    ) -> Result<Option<(String, WorkWrite)>, String> {
        let mut write = self.work_write()?;
        let mut text = self.worker_delta(&mut write).await?.unwrap_or_default();
        if let Some(choices) = self.choice_delta(session, &mut write).await? {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&choices);
        }
        let key = format!("call_cursor/{session}");
        let (rev, through) = self
            .baka
            .read::<u64>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if let Some((sequence, delta)) = self
            .durable
            .call_delta(
                self.run_owner(),
                session.into(),
                through.unwrap_or_default(),
            )
            .await
            .map_err(|e| e.to_string())?
        {
            text.push_str(&format!(
                "\n<sealed_call_history>\n{delta}\n</sealed_call_history>"
            ));
            write.put(key, rev, &sequence)?;
        }
        Ok((!text.is_empty()).then_some((text, write)))
    }

    async fn worker_delta(&self, write: &mut WorkWrite) -> Result<Option<String>, String> {
        let mut cursors = self.baka.records::<Cursor>(CURSORS).await?;
        let watches = self.work_watches().await?;
        if watches.is_empty() && cursors.is_empty() {
            return Ok(None);
        }
        let after = watches
            .keys()
            .filter(|r| r.root_id == self.data_source.state_domain)
            .map(|r| {
                (
                    r.session_id.clone(),
                    cursors
                        .get(&r.qualified_id())
                        .map_or(0, |(_, c)| c.queue_revision),
                )
            })
            .collect();
        let mut updates = self
            .canonical_catalog()?
            .updates(after)
            .await
            .map_err(|e| e.to_string())?;
        let records = if watches.values().all(|(_, w)| w.work_item_id.is_none()) {
            BTreeMap::new()
        } else {
            self.baka.records::<WorkItemRecord>(ITEMS).await?
        };
        let mut facts = vec![];
        for (worker, (_, watch)) in &watches {
            let id = worker.qualified_id();
            let (revision, previous) = cursors.remove(&id).unwrap_or_default();
            let item = watch.work_item_id.as_ref().and_then(|id| records.get(id));
            let mut current = Cursor {
                mode: Some(watch.mode),
                item: item.and_then(|(rev, record)| rev.map(|r| (record.id.clone(), r))),
                ..Default::default()
            };
            let mut delta = serde_json::to_value(worker).map_err(|e| e.to_string())?;
            delta["mode"] = json!(watch.mode);
            let mut changed = previous.mode != current.mode || previous.item != current.item;
            if changed {
                delta["adopted"] = json!(watch.adopted);
                if let Some((_, item)) = item {
                    let title = match (&item.title, &watch.remote) {
                        (Some(title), _) => title.clone(),
                        (None, Some(remote)) => remote.snapshot.member.title.clone(),
                        (None, None) => self.session(&worker.session_id).await?.configuration.title,
                    };
                    delta["item"] =
                        json!({"id":item.id,"title":title,"status":item.status_override});
                }
            }
            if let Some(remote) = &watch.remote {
                current.queue_revision = remote.version;
                current.finished = remote.snapshot.terminal.as_ref().and(remote.snapshot.run);
                if let Some(pending) = previous.pending {
                    pending.project(&mut delta);
                    changed = true;
                }
            } else {
                let update = updates
                    .remove(&worker.session_id)
                    .expect("catalog entry for each requested worker");
                current.queue_revision = update.queue_revision;
                current.finished = update.finished.as_ref().map(|(run, _)| *run);
                if let Some(user) = update.user_preview {
                    delta["user"] = user.preview.into();
                    changed = true;
                }
                if current.finished != previous.finished
                    && let Some((run, terminal)) = update.finished
                {
                    delta["result"] = json!(terminal);
                    if watch.notified != Some(run) || watch.report == Report::Idle {
                        let result = self.run_result(&worker.session_id, run, &terminal).await?;
                        delta["summary"] =
                            json!(result.reply.or(result.failure).map(|text| preview(&text)));
                    }
                    changed = true;
                }
            }
            if changed {
                facts.push(delta);
                write.put(format!("{CURSORS}{id}"), revision, &current)?;
            }
        }
        for (id, (revision, previous)) in cursors {
            let mut delta =
                serde_json::to_value(self.work_member(None, &id)?).map_err(|e| e.to_string())?;
            delta["detached"] = json!(true);
            if let Some(pending) = previous.pending {
                pending.project(&mut delta);
            }
            facts.push(delta);
            write.delete(format!("{CURSORS}{id}"), revision);
        }
        if facts.is_empty() {
            return Ok(None);
        }
        let data = serde_json::to_string(&facts)
            .map_err(|e| e.to_string())?
            .replace('<', "\\u003c");
        Ok(Some(format!(
            "<work_facts_delta>\n{data}\n</work_facts_delta>"
        )))
    }
}

#[tokio::test]
async fn work_items_detach_group_rolls_back_all_members_on_revision_conflict() {
    use crate::owner::settings_test_support::{Boundary, Script, mock_ai};

    let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
    let fx = Boundary::open(mock, true).await;
    let opened = fx
        .mutate(
            "openBaka",
            json!({"workspace":{"kind":"directory","path":fx.ws_path}}),
        )
        .await;
    let baka = opened["sessionId"].as_str().unwrap();
    let change = "changeBakaWorkItem";
    let a = fx.create_session_with_tools("first", &[]).await;
    let b = fx.create_session_with_tools("second", &[]).await;
    let other = fx.create_session_with_tools("other", &[]).await;
    for session in [&a, &b, &other] {
        fx.mutate(change, json!({"kind":"adopt","sessionId":session}))
            .await;
    }
    let (id, group) = fx
        .owner
        .group_work(
            WorkGroup {
                id: None,
                title: "release".into(),
                member_session_ids: vec![a, b],
                choice_ids: vec![],
                blocked: false,
            },
            baka,
        )
        .await
        .unwrap();
    let writer = fx.owner.store.data_writer().unwrap();
    writer.write(group).await.unwrap();
    let mut pending = fx.owner.work_write().unwrap();
    fx.owner.detach_item(baka, &id, &mut pending).await.unwrap();
    fx.mutate(
        change,
        json!({"kind":"mute_needs_you","id":id,"muted":true}),
    )
    .await;
    let before = fx.query("bakaWorkItems", json!({})).await;
    let group = before["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap();
    assert_eq!(group["members"].as_array().unwrap().len(), 2);
    let error = writer.write(pending).await.unwrap_err();
    assert!(
        matches!(error.underlying(), RootError::RevisionConflict { .. }),
        "{error:?}"
    );
    assert_eq!(fx.query("bakaWorkItems", json!({})).await, before);

    let result = fx
        .mutate(change, json!({"kind":"detach_item","id":id}))
        .await;
    assert_eq!(result["id"], id);
    let after = fx.query("bakaWorkItems", json!({})).await;
    assert_eq!(after["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        after["items"][0]["id"],
        fx.owner.work_member(None, &other).unwrap().qualified_id()
    );
    assert_eq!(
        fx.owner.baka_work_session_ids().await.unwrap(),
        [other.as_str()]
    );
    fx.mutate(change, json!({"kind":"detach_item","id":other}))
        .await;
    assert!(fx.owner.baka_work_session_ids().await.unwrap().is_empty());
    fx.shutdown().await;
}
