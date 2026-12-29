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

use super::*;

pub(super) const CREATIONS: &str = "work_create/";
pub(super) const ADOPTIONS: &str = "work_adopt/";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct BindingIntent {
    pub(super) binding: Uuid,
    manager: String,
    root: String,
    mode: WorkMode,
}

fn intent_key(binding: Uuid, member: Option<&WorkMemberRef>) -> String {
    match member {
        Some(member) => format!("{ADOPTIONS}{}", member.qualified_id()),
        None => format!("{CREATIONS}{binding}"),
    }
}

impl Owner {
    pub(super) async fn stage_watch(
        &self,
        write: &mut WorkWrite,
        member: &WorkMemberRef,
        revision: Option<u64>,
        watch: Watch,
        mut cursor: Cursor,
    ) -> Result<(), String> {
        let key = format!("{CURSORS}{}", member.qualified_id());
        let (rev, prior) = self
            .baka
            .read::<Cursor>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(previous) = prior {
            cursor.pending = previous.pending;
        }
        write.put(key, rev, &cursor)?;
        write.put(watch_key(&self.member_key(member)), revision, &watch)
    }

    pub(super) fn stage_unbind(
        &self,
        write: &mut WorkWrite,
        manager: &str,
        member: &WorkMemberRef,
        watch: &Watch,
    ) -> Result<(), String> {
        let Some(remote) = &watch.remote else {
            return Ok(());
        };
        if remote.manager_session_id != manager {
            return Err("baka_work_manager_changed".into());
        }
        self.retire_binding(write, manager, member, remote.binding_id)
    }

    pub(super) fn retire_binding(
        &self,
        write: &mut WorkWrite,
        manager: &str,
        member: &WorkMemberRef,
        binding: Uuid,
    ) -> Result<(), String> {
        write
            .outgoing
            .push(self.unbind_remote_worker(member, manager, binding)?);
        write.put(format!("retired_binding/{binding}"), None, &true)
    }

    pub(in crate::owner) async fn manages_remote_worker(
        &self,
        manager: &str,
        member: &WorkMemberRef,
    ) -> Result<bool, String> {
        let (_, watch) = self
            .baka
            .read::<Watch>(&watch_key(&self.member_key(member)))
            .await
            .map_err(|e| e.to_string())?;
        Ok(watch
            .and_then(|w| w.remote)
            .is_some_and(|r| r.manager_session_id == manager))
    }

    pub(in crate::owner) async fn begin_remote_creation(
        &self,
        manager: &str,
        root: &str,
        binding: Uuid,
        mode: WorkMode,
    ) -> Result<(), String> {
        self.begin_binding(manager, root, binding, mode, None)
            .await
            .map(|_| ())
    }

    pub(super) async fn begin_remote_adoption(
        &self,
        manager: &str,
        member: &WorkMemberRef,
        operation: Uuid,
        mode: WorkMode,
    ) -> Result<Uuid, String> {
        self.begin_binding(manager, &member.root_id, operation, mode, Some(member))
            .await
    }

    async fn begin_binding(
        &self,
        manager: &str,
        root: &str,
        binding: Uuid,
        mode: WorkMode,
        member: Option<&WorkMemberRef>,
    ) -> Result<Uuid, String> {
        // Create learns the worker id from the receipt. Adopt already knows
        // the worker, so another user operation can resume its original Bind.
        let key = intent_key(binding, member);
        let intent = BindingIntent {
            binding,
            manager: manager.into(),
            root: root.into(),
            mode,
        };
        let (revision, current) = self
            .baka
            .read::<BindingIntent>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if let Some(existing) = current {
            if existing.manager != manager || existing.root != root || existing.mode != mode {
                return Err("baka_work_binding_conflict".into());
            }
            return Ok(existing.binding);
        }
        // A consumed Create cannot be reopened. A detached worker can be adopted again.
        if member.is_none() && revision.is_some() {
            return Ok(binding);
        }
        // The archive transaction removes all outstanding intents. Check the
        // registration here so a late caller cannot reserve one after reset.
        let mut write = self.work_write()?;
        write.manager = Some(manager.into());
        write.put(key, revision, &intent)?;
        write
            .writer
            .clone()
            .write(write)
            .await
            .map_err(|e| e.to_string())?;
        Ok(binding)
    }

    pub(in crate::owner) async fn cancel_remote_binding(
        &self,
        binding: Uuid,
        member: Option<&WorkMemberRef>,
    ) -> Result<(), String> {
        let key = intent_key(binding, member);
        let (rev, intent) = self
            .baka
            .read::<BindingIntent>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if intent.is_some_and(|intent| intent.binding == binding) {
            self.baka
                .storage
                .batch(vec![Mutation {
                    key,
                    expected_revision: rev,
                    data: Data::Deleted,
                }])
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    // Create publishes version one. Bind starts at version zero, before
    // the first real progress update.
    pub(in crate::owner) async fn register_remote_creation(
        &self,
        manager: &str,
        binding: Uuid,
        snapshot: WorkSnapshot,
    ) -> Result<(), String> {
        let member = WorkMemberRef {
            root_id: snapshot.member.root_id.clone(),
            session_id: snapshot.member.session_id.clone(),
        };
        let mut write = self.work_write()?;
        self.stage_creation(&mut write, &member, manager, binding, snapshot)
            .await?;
        if write.mutations.is_empty() {
            return Ok(());
        }
        match write.writer.clone().write(write).await {
            Ok(()) => Ok(()),
            Err(error) if matches!(error.underlying(), RootError::RevisionConflict { .. }) => {
                self.check_created_binding(manager, &member, binding).await
            }
            Err(error) => Err(error.to_string()),
        }
    }

    async fn stage_creation(
        &self,
        write: &mut WorkWrite,
        member: &WorkMemberRef,
        manager: &str,
        binding: Uuid,
        snapshot: WorkSnapshot,
    ) -> Result<(), String> {
        let adopted = snapshot.member.adopted;
        let key = intent_key(binding, adopted.then_some(member));
        let (rev, intent) = self
            .baka
            .read::<BindingIntent>(&key)
            .await
            .map_err(|e| e.to_string())?;
        let Some(intent) = intent else {
            return self.check_created_binding(manager, member, binding).await;
        };
        if intent.binding != binding || intent.manager != manager || intent.root != member.root_id {
            return Err("baka_work_binding_conflict".into());
        }
        let mode = intent.mode;
        let version = u64::from(!adopted);
        let finished = snapshot.terminal.as_ref().and(snapshot.run);
        let watch = Watch {
            mode,
            adopted,
            notified: finished,
            created_at: now(),
            remote: Some(RemoteWork {
                manager_session_id: intent.manager,
                binding_id: binding,
                version,
                snapshot,
            }),
            ..Default::default()
        };
        let (revision, existing) = self
            .baka
            .read::<Watch>(&watch_key(&member.qualified_id()))
            .await
            .map_err(|e| e.to_string())?;
        if existing.is_some() {
            return self.check_created_binding(manager, member, binding).await;
        }
        write.delete(key, rev);
        self.stage_watch(
            write,
            member,
            revision,
            watch,
            Cursor {
                mode: (!adopted).then_some(mode),
                queue_revision: version,
                finished,
                ..Default::default()
            },
        )
        .await
    }

    async fn check_created_binding(
        &self,
        manager: &str,
        member: &WorkMemberRef,
        binding: Uuid,
    ) -> Result<(), String> {
        let (_, watch) = self
            .baka
            .read::<Watch>(&watch_key(&member.qualified_id()))
            .await
            .map_err(|e| e.to_string())?;
        if watch
            .and_then(|w| w.remote)
            .is_some_and(|r| r.binding_id == binding && r.manager_session_id == manager)
            || self.binding_retired(binding).await?
        {
            return Ok(());
        }
        Err("baka_work_binding_conflict".into())
    }

    async fn binding_retired(&self, id: Uuid) -> Result<bool, String> {
        Ok(self
            .baka
            .read::<bool>(&format!("retired_binding/{id}"))
            .await
            .map_err(|e| e.to_string())?
            .1
            .is_some())
    }

    pub(in crate::owner) async fn archive_intent_current(
        &self,
        root: &str,
        session: &str,
        archive_id: Uuid,
    ) -> Result<bool, String> {
        let member = WorkMemberRef {
            root_id: root.into(),
            session_id: session.into(),
        };
        let (_, watch) = self
            .baka
            .read::<Watch>(&watch_key(&member.qualified_id()))
            .await
            .map_err(|e| e.to_string())?;
        Ok(watch.is_some_and(|watch| {
            watch.mode == WorkMode::Delegated && watch.report == Report::Archiving(archive_id)
        }))
    }

    pub(in crate::owner) async fn receive_work_update(
        &self,
        inbox: Inbox,
        update: WorkUpdate,
        request: Uuid,
    ) -> Result<NativeMutation<Value>, String> {
        let member = WorkMemberRef {
            root_id: inbox.source_root.clone(),
            session_id: update.snapshot.member.session_id.clone(),
        };
        let id = member.qualified_id();
        let key = watch_key(&id);
        let (mut revision, mut watch) = self
            .baka
            .read::<Watch>(&key)
            .await
            .map_err(|e| e.to_string())?;
        if watch.is_none() && update.version == 1 && update.snapshot.member.adopted {
            let (_, pending) = self
                .baka
                .read::<BindingIntent>(&intent_key(update.binding_id, Some(&member)))
                .await
                .map_err(|e| e.to_string())?;
            if let Some(intent) = pending
                && intent.binding == update.binding_id
                && intent.manager == update.manager_session_id
            {
                // Restore the original Bind baseline before applying the first
                // real user input or terminal transition.
                let baseline = self
                    .bind_remote_worker(&member, &intent.manager, intent.binding, request)
                    .await?;
                self.register_remote_creation(&intent.manager, intent.binding, baseline)
                    .await?;
                (revision, watch) = self
                    .baka
                    .read::<Watch>(&key)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        let mut write = self.work_write()?;
        write.inbox = Some(inbox);
        if let Some(mut watch) = watch {
            let remote = watch.remote.as_mut().ok_or("baka_remote_watch_missing")?;
            if remote.binding_id != update.binding_id
                || remote.manager_session_id != update.manager_session_id
            {
                if !self.binding_retired(update.binding_id).await? {
                    return Err("baka_work_binding_conflict".into());
                }
            } else if update.version > remote.version {
                if update.version != remote.version + 1 {
                    return Ok(NativeMutation::Returned(json!({"retry":true})));
                }
                let mut next = update.snapshot;
                next.member.adopted = watch.adopted;
                let finished = next.terminal.is_some()
                    && (next.run != remote.snapshot.run || remote.snapshot.terminal.is_none());
                if finished || update.user_preview.is_some() {
                    let cursor_key = format!("{CURSORS}{id}");
                    let (rev, cursor) = self
                        .baka
                        .read::<Cursor>(&cursor_key)
                        .await
                        .map_err(|e| e.to_string())?;
                    let mut cursor = cursor.ok_or("baka_remote_cursor_missing")?;
                    cursor.pending.get_or_insert_default().record(
                        update.user_preview.as_ref(),
                        next.terminal.as_ref().filter(|_| finished),
                        next.summary.as_deref(),
                    );
                    write.put(cursor_key, rev, &cursor)?;
                }
                if matches!(watch.report, Report::Archiving(_)) {
                    if next.run != watch.notified {
                        watch.report = Report::Idle;
                    } else if next.member.archived {
                        watch.report = Report::Archived;
                    }
                }
                remote.version = update.version;
                remote.snapshot = next;
                write.put(key, revision, &watch)?;
            }
        } else if !self.binding_retired(update.binding_id).await? {
            // A reset may have retired the intent before the worker id was known.
            // Its first update now gives us the address for the unbind outbox.
            self.baka.load().await.map_err(|e| e.to_string())?;
            if !self.baka.is(&update.manager_session_id)
                || self
                    .active_baka_session(Some(&update.manager_session_id))
                    .await?
                    .is_none()
            {
                self.retire_binding(
                    &mut write,
                    &update.manager_session_id,
                    &member,
                    update.binding_id,
                )?;
            } else if update.version == 1 && !update.snapshot.member.adopted {
                self.stage_creation(
                    &mut write,
                    &member,
                    &update.manager_session_id,
                    update.binding_id,
                    update.snapshot,
                )
                .await?;
            } else {
                return Ok(NativeMutation::Returned(json!({"retry":true})));
            }
        }
        Ok(NativeMutation::Commit {
            value: Value::Null,
            change: write.writer.clone().prepare(write),
        })
    }
}
