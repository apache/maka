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
use maka_event_log::{
    StoreError,
    root_store::DataChange,
    writeback::{Prepared, Statement},
};
use maka_plugin_core::storage::{Mutation, Record};
use maka_sandbox::workspace::BindingRef;

#[derive(Clone, Copy)]
enum ReplyFormat {
    Created,
    SessionCreate,
    Baka,
}

pub(super) enum Purpose {
    Session {
        session_create_tool: bool,
    },
    Room {
        session_create_tool: bool,
    },
    CrossRoot {
        kind: SessionKind,
        relay: Relay,
    },
    Baka {
        guard: Arc<tokio::sync::OwnedMutexGuard<()>>,
        mutations: Vec<Mutation>,
    },
}

impl Purpose {
    pub(super) fn is_room(&self) -> bool {
        matches!(
            self,
            Self::Room { .. }
                | Self::CrossRoot {
                    kind: SessionKind::Room,
                    ..
                }
        )
    }
}

pub(super) struct Relay {
    pub inbox: maka_agent_state::cross_root::Inbox,
    pub material: Value,
    pub manager_session_id: Option<String>,
    pub owner: maka_agent_facts::durable::RunOwner,
}

pub(super) enum PreparedCreation {
    Rejected(Rejection),
    Ready(DataChange),
}
impl PreparedCreation {
    pub(super) fn into_session(self) -> NativeMutation<Created> {
        match self {
            Self::Rejected(reason) => NativeMutation::Returned(Created::Rejected { reason }),
            Self::Ready(change) => NativeMutation::Computed { change },
        }
    }
    pub(super) fn into_session_create(self) -> NativeMutation<SessionCreateOutput> {
        match self {
            Self::Rejected(reason) => {
                NativeMutation::Returned(SessionCreateOutput::Rejected { reason })
            }
            Self::Ready(change) => NativeMutation::Computed { change },
        }
    }
    pub(super) fn into_baka(self) -> NativeMutation<BakaOpened> {
        match self {
            Self::Rejected(_) => NativeMutation::Returned(BakaOpened::Rejected {
                reason: BakaRejection::CreationRejected,
            }),
            Self::Ready(change) => NativeMutation::Computed { change },
        }
    }
}

impl Owner {
    #[expect(
        clippy::too_many_arguments,
        reason = "Creation atomically binds the original operation, workspace, caller fence, purpose and configuration"
    )]
    pub(super) async fn prepare_created_session<F>(
        &self,
        id: &str,
        operation: &maka_plugin_core::operation::RecoveryRef,
        workspace: &Workspace,
        project: Option<maka_event_log::root_store::ProjectWorkspacePlan>,
        scope: &maka_capabilities::call::Scope,
        caller: Option<maka_agent_state::CallerFence>,
        worktree_pin: Option<maka_event_log::root_store::WorktreePin>,
        purpose: Purpose,
        work_mode: Option<WorkMode>,
        layout: Option<maka_room_runtime::RoomLayout>,
        configuration: F,
    ) -> Result<PreparedCreation, String>
    where
        F: Fn(BindingRef) -> StoredSessionConfiguration + std::marker::Send + 'static,
    {
        let (reply_format, guard, mutations, relay) = match purpose {
            Purpose::Session {
                session_create_tool,
            } => (
                if session_create_tool {
                    ReplyFormat::SessionCreate
                } else {
                    ReplyFormat::Created
                },
                None,
                self.prepare_baka_watch(scope, id, work_mode).await?,
                None,
            ),
            Purpose::Room {
                session_create_tool,
            } => (
                if session_create_tool {
                    ReplyFormat::SessionCreate
                } else {
                    ReplyFormat::Created
                },
                None,
                Vec::new(),
                None,
            ),
            Purpose::CrossRoot { relay, .. } => {
                (ReplyFormat::SessionCreate, None, Vec::new(), Some(relay))
            }
            Purpose::Baka { guard, mutations } => (ReplyFormat::Baka, Some(guard), mutations, None),
        };
        let writer = match scope.identity.agent() {
            Some(execution) => {
                let custody = scope.work_custody().ok_or("agent_work_custody_required")?;
                self.store
                    .data_writer_for_work(custody.as_ref(), &execution.session_id)
            }
            None => self.store.data_writer(),
        }
        .map_err(|error| error.to_string())?;
        let mut selected = workspace.clone();
        let creation = match self
            .store
            .prepare_session_creation(
                maka_event_log::root_store::SessionCreationRequest {
                    id,
                    fingerprint: &operation.fingerprint,
                    owner_scope: &self.prefix,
                    workspace: move |project_id| {
                        if let Some(project_id) = project_id {
                            selected.project_id = Some(project_id);
                        }
                        selected
                    },
                    project,
                    now: now(),
                },
                &writer,
                move |binding| Ok(serde_json::to_value(configuration(binding))?),
            )
            .await
        {
            Ok(creation) => creation,
            Err(error) => {
                if let Some(reason) = creation_rejection(&error) {
                    return Ok(PreparedCreation::Rejected(reason));
                }
                return Err(error.to_string());
            }
        };
        let planned = self
            .canonical_catalog()?
            .planned_empty(id)
            .map_err(|error| error.to_string())?;
        let room = layout
            .map(|layout| {
                self.rooms()
                    .map(|rooms| rooms.create_with_layout(id.to_owned(), layout))
            })
            .transpose()?;
        let source = self.data_source.clone();
        let change = writer
            .prepare_result(|accepted| {
                let extra = if mutations.is_empty() {
                    None
                } else {
                    Some(self.baka.prepare_creation_storage(mutations, &accepted)?)
                };
                Ok(Creation {
                    creation,
                    room,
                    extra,
                    planned,
                    source,
                    reply_format,
                    relay,
                    guard,
                    _worktree_pin: worktree_pin,
                    caller,
                    baka: self.baka.clone(),
                })
            })
            .map_err(|error| error.to_string())?;
        Ok(PreparedCreation::Ready(change))
    }
}

struct Creation<S, B> {
    creation: S,
    room: Option<maka_agent_state::room::CreateRoom>,
    extra: Option<(Option<usize>, B)>,
    planned: maka_agent_state::session_catalog::PlannedCatalog,
    source: DataSource,
    reply_format: ReplyFormat,
    relay: Option<Relay>,
    guard: Option<Arc<tokio::sync::OwnedMutexGuard<()>>>,
    _worktree_pin: Option<maka_event_log::root_store::WorktreePin>,
    caller: Option<maka_agent_state::CallerFence>,
    baka: Arc<baka::Baka>,
}

#[derive(Serialize)]
#[serde(transparent)]
struct CreationResult<T, E> {
    reply: Value,
    #[serde(skip)]
    success: Option<CreationCommit<T, E>>,
}
struct CreationCommit<T, E> {
    inner: T,
    extra: Option<E>,
    baka: Arc<baka::Baka>,
    registration: Option<baka::Registration>,
}
fn creation_reply(format: ReplyFormat, reason: Rejection) -> Result<Value, StoreError> {
    Ok(match format {
        ReplyFormat::Baka => serde_json::to_value(BakaOpened::Rejected {
            reason: BakaRejection::CreationRejected,
        })?,
        ReplyFormat::Created => serde_json::to_value(Created::Rejected { reason })?,
        ReplyFormat::SessionCreate => {
            serde_json::to_value(SessionCreateOutput::Rejected { reason })?
        }
    })
}
impl<S, B> Statement for Creation<S, B>
where
    S: Statement<Value = SessionRecord, Output = SessionRecord>,
    B: Statement<Value = Vec<Record>, Output = Vec<Record>>,
{
    type Value = CreationResult<S::Value, B::Value>;
    type Output = (Value, Option<(S::Output, Option<B::Output>)>);
    const PREPARE_OFF_THREAD: bool = S::PREPARE_OFF_THREAD || B::PREPARE_OFF_THREAD;

    fn allows_optimistic_batch(&self) -> bool {
        self.creation.allows_optimistic_batch()
            && self
                .room
                .as_ref()
                .is_none_or(Statement::allows_optimistic_batch)
            && self
                .extra
                .as_ref()
                .is_none_or(|(_, statement)| statement.allows_optimistic_batch())
    }
    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = self.creation.retain();
        if let Some((_, extra)) = &self.extra {
            retained.extend(extra.retain());
        }
        if let Some(guard) = &self.guard {
            retained.push(guard.clone());
        }
        retained
    }
    fn prepare(self) -> Result<Self, StoreError> {
        Ok(Self {
            creation: self.creation.prepare()?,
            extra: self
                .extra
                .map(|(index, statement)| statement.prepare().map(|statement| (index, statement)))
                .transpose()?,
            ..self
        })
    }
    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        let reply_format = self.reply_format;
        let reply_only = |reply| Prepared {
            value: CreationResult {
                reply,
                success: None,
            },
            changed: false,
            notification: maka_event_log::writeback::Notification::NONE,
        };
        if let Some(relay) = &self.relay
            && let Some(receipt) = relay.inbox.read(connection)?
        {
            return Ok(reply_only(receipt));
        }
        if let Some(caller) = &self.caller {
            let reason = match caller.status(connection)? {
                maka_agent_state::CallerStatus::Current => None,
                maka_agent_state::CallerStatus::Unavailable => Some(Rejection::SessionUnavailable),
                maka_agent_state::CallerStatus::AuthorizationChanged => {
                    Some(Rejection::WorkspaceUnavailable)
                }
            };
            if let Some(reason) = reason {
                return Ok(Prepared {
                    value: CreationResult {
                        reply: creation_reply(reply_format, reason)?,
                        success: None,
                    },
                    changed: false,
                    notification: maka_event_log::writeback::Notification::NONE,
                });
            }
        }
        let written = creation_sql(
            connection,
            || {
                let creation = self.creation.execute(connection)?;
                let mut changed = creation.changed;
                let mut notification = creation.notification;
                let is_room = self.room.is_some();
                if let Some(room) = &self.room {
                    let room = room.execute(connection)?;
                    changed |= room.changed;
                    notification = notification.combine(room.notification);
                }
                let mut registration = None;
                let mut extra_value = None;
                if let Some((index, extra)) = &self.extra {
                    if index.is_none() {
                        maka_agent_state::cross_root::WorkRoute::ensure_unbound(
                            connection,
                            &creation.value.id,
                        )?;
                    }
                    let extra = extra.execute(connection)?;
                    changed |= extra.changed;
                    notification = notification.combine(extra.notification);
                    if extra.changed {
                        notification =
                            notification.with_topic(maka_event_log::CommitTopic::BakaWatches);
                    }
                    if let Some(index) = *index {
                        registration =
                            Some(baka::Registration::from_record(extra.value[index].clone())?);
                    }
                    extra_value = Some(extra.value);
                }
                let mut record = self.planned.record(creation.value.clone())?;
                record.is_room = is_room;
                let reply = match reply_format {
                    ReplyFormat::Baka => serde_json::to_value(BakaOpened::Opened {
                        session_id: record.metadata.id,
                        created: true,
                    })?,
                    ReplyFormat::Created | ReplyFormat::SessionCreate => {
                        let session = crate::service::summary_for(&self.source, record).map_err(
                            |diagnostic| StoreError::StatementRejected {
                                cause: Arc::new(StoreError::InvalidTransition(diagnostic.clone())),
                                diagnostic,
                            },
                        )?;
                        if let Some(relay) = &self.relay
                            && let Some(manager) = &relay.manager_session_id
                        {
                            cross_root::workers::bind_created(
                                connection,
                                &relay.owner,
                                &relay.inbox,
                                manager,
                                &session,
                            )?;
                            notification = notification
                                .with_sessions([cross_root::workers::WORK_ROUTES.to_owned()]);
                            changed = true;
                        }
                        match reply_format {
                            ReplyFormat::SessionCreate => {
                                serde_json::to_value(SessionCreateOutput::Created {
                                    session: Box::new(session),
                                })?
                            }
                            _ => serde_json::to_value(Created::Created {
                                session: Box::new(session),
                            })?,
                        }
                    }
                };
                Ok(Prepared {
                    value: CreationResult {
                        reply,
                        success: Some(CreationCommit {
                            inner: creation.value,
                            extra: extra_value,
                            baka: self.baka.clone(),
                            registration,
                        }),
                    },
                    changed,
                    notification,
                })
            },
            creation_rejection,
        )?;
        let mut result = match written {
            Ok(success) => success,
            Err(reason) => reply_only(creation_reply(reply_format, reason)?),
        };
        if let Some(relay) = &self.relay {
            relay
                .inbox
                .record(connection, &result.value.reply, Some(&relay.material))?;
            result.changed = true;
        }
        Ok(result)
    }
    fn committed(value: Self::Value) -> Self::Output {
        let converted = value.success.map(|success| {
            let inner = S::committed(success.inner);
            let extra = success.extra.map(B::committed);
            if let Some(registration) = success.registration {
                success.baka.observe(registration);
            }
            (inner, extra)
        });
        (value.reply, converted)
    }
    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error.underlying(), StoreError::StatementRejected { .. })
            || maka_agent_state::cross_root::Inbox::is_conflict(error)
            || S::isolated_rejection(error)
            || B::isolated_rejection(error)
    }
}

// These publications may have written metadata before a business CAS rejects.
// Only a successful local rollback permits returning that typed rejection.
pub(in crate::owner) fn creation_sql<T, R>(
    connection: &rusqlite::Connection,
    execute: impl FnOnce() -> Result<Prepared<T>, StoreError>,
    rejected: impl FnOnce(&StoreError) -> Option<R>,
) -> Result<Result<Prepared<T>, R>, StoreError> {
    connection.execute_batch("SAVEPOINT agent_creation_publication")?;
    match execute() {
        Ok(value) => {
            connection.execute_batch("RELEASE agent_creation_publication")?;
            Ok(Ok(value))
        }
        Err(cause) => match rejected(&cause) {
            Some(rejection) => {
                connection.execute_batch("ROLLBACK TO agent_creation_publication; RELEASE agent_creation_publication")
                    .map_err(|cleanup| StoreError::RollbackFailed { cause: Arc::new(cause), cleanup })?;
                Ok(Err(rejection))
            }
            None => Err(cause),
        },
    }
}
pub(in crate::owner) fn rejection_cause(error: &StoreError) -> &StoreError {
    match error {
        StoreError::Shared(cause) | StoreError::StatementRejected { cause, .. } => {
            rejection_cause(cause)
        }
        error => error,
    }
}
pub(in crate::owner) fn creation_rejection(error: &StoreError) -> Option<Rejection> {
    use maka_event_log::root_store::CreationRejection;
    match rejection_cause(error) {
        StoreError::Project(_) => Some(Rejection::WorkspaceUnavailable),
        StoreError::SessionNotFound
        | StoreError::SessionRetired
        | StoreError::SessionConflict
        | StoreError::SessionCreationRejected(
            CreationRejection::MissingDependency
            | CreationRejection::Retired
            | CreationRejection::IdentityConflict
            | CreationRejection::SourceRevisionConflict { .. },
        ) => Some(Rejection::SessionUnavailable),
        StoreError::SessionCreationRejected(
            CreationRejection::MissingWorkspaceBinding | CreationRejection::StaleWorkspaceBinding,
        ) => Some(Rejection::WorkspaceUnavailable),
        StoreError::SessionBusy
        | StoreError::RevisionConflict { .. }
        | StoreError::SessionRevisionConflict { .. }
        | StoreError::EventConflict => Some(Rejection::Busy),
        StoreError::InvalidTransition(reason)
            if matches!(
                reason.as_str(),
                "prepared workspace binding changed" | "prepared project identity changed"
            ) =>
        {
            Some(Rejection::WorkspaceUnavailable)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::owner::settings_test_support::{
        Boundary, Script, last_user, mock_ai, reply, tool_call,
    };
    use serde_json::{Value, json};
    use std::sync::Arc;

    #[tokio::test]
    async fn create_direct_adopts_before_the_first_message_without_a_parent() {
        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            script.outputs.lock().await.push(last_user(&req).to_owned());
            tool_call(format!("sleep-{n}"), "sleep", json!({}))
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let opened = fx.mutate("openBaka", json!({})).await;
        let baka = opened["sessionId"].as_str().unwrap();
        let created = fx
            .mutate(
                "create",
                json!({
                    "title": "Review",
                    "labels": [],
                    "workspace": {"kind":"directory","path":fx.ws_path},
                    "bakaWorkMode": "direct"
                }),
            )
            .await;
        assert_eq!(created["kind"], "created", "{created}");
        let id = created["session"]["id"].as_str().unwrap();
        assert_eq!(created["session"]["parentSessionId"], Value::Null);
        let snapshot = fx.query("bakaWorkItems", json!({})).await;
        let item = &snapshot["items"][0];
        let root = fx.root.root_id();
        assert_eq!(item["id"], format!("maka://root/{root}/session/{id}"));
        assert_eq!(item["members"][0]["rootId"], root);
        assert_eq!(item["members"][0]["sessionId"], id);
        assert_eq!(item["mode"], "direct");
        assert_eq!(item["members"][0]["adopted"], true);

        let sent = fx
            .send(baka, json!({"message":"status","backend":fx.backend()}))
            .await;
        fx.wait_done(baka, &sent).await;
        assert_eq!(script.count("\"adopted\":true").await, 1);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn baka_session_create_uses_direct_or_defaults_to_delegated() {
        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |script, req, n| async move {
            script.outputs.lock().await.push(last_user(&req).to_owned());
            match n {
                0 => tool_call(
                    "first".into(),
                    "SessionCreate",
                    json!({"title":"Review","workMode":"direct"}),
                ),
                1 => tool_call("second".into(), "SessionCreate", json!({"title":"Build"})),
                _ => tool_call(format!("sleep-{n}"), "sleep", json!({})),
            }
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        let opened = fx.mutate("openBaka", json!({})).await;
        let baka = opened["sessionId"].as_str().unwrap();
        let sent = fx
            .send(baka, json!({"message":"start","backend":fx.backend()}))
            .await;
        fx.wait_done(baka, &sent).await;
        let snapshot = fx.query("bakaWorkItems", json!({})).await;
        let items = snapshot["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{snapshot}");
        for (title, mode) in [("Review", "direct"), ("Build", "delegated")] {
            let item = items.iter().find(|item| item["title"] == title).unwrap();
            assert_eq!(item["mode"], mode);
            assert_eq!(item["members"][0]["adopted"], false);
            let observed = fx
                .query(
                    "observe",
                    json!({"sessionId":item["members"][0]["sessionId"]}),
                )
                .await;
            assert_eq!(observed["session"]["parentSessionId"], baka);
        }
        let sent = fx.send(baka, json!("check progress")).await;
        fx.wait_done(baka, &sent).await;
        assert_eq!(script.count("check progress").await, 1);
        assert_eq!(script.count("<work_facts_delta>").await, 0);
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn ordinary_agent_cannot_set_session_create_work_mode() {
        let script = Arc::new(Script::default());
        let mock = mock_ai(script.clone(), |_, _, n| async move {
            match n {
                0 => tool_call(
                    "create".into(),
                    "SessionCreate",
                    json!({"title":"Review","workMode":"direct"}),
                ),
                _ => reply("done"),
            }
        })
        .await;
        let fx = Boundary::open(mock, true).await;
        fx.mutate("openBaka", json!({})).await;
        let agent = fx
            .create_session_with_tools("Caller", &["SessionCreate"])
            .await;
        let sent = fx.send(&agent, json!("start")).await;
        fx.wait_done(&agent, &sent).await;
        assert_eq!(script.count("Only Baka can set workMode").await, 1);
        assert_eq!(
            fx.query("bakaWorkItems", json!({})).await["items"],
            json!([])
        );
        fx.shutdown().await;
    }
}
