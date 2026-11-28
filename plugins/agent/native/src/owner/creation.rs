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

enum ReplyFormat {
    Created,
    SessionCreate,
    Bot,
    Dossier {
        opening: Arc<runs::Ordered>,
        store: maka_agent_state::discovery::DiscoveryStore,
        topic: TopicId,
    },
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
    Dossier {
        opening: Arc<runs::Ordered>,
        topic: TopicId,
        workspace: Option<(Workspace, maka_sandbox::workspace::BindingStamp)>,
    },
    Bot {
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
    pub(super) fn into_bot(self) -> NativeMutation<BotOpened> {
        match self {
            Self::Rejected(_) => NativeMutation::Returned(BotOpened::Rejected {
                reason: BotRejection::CreationRejected,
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
        purpose: Purpose,
        preset: Option<presets::CreationFence>,
        configuration: F,
    ) -> Result<PreparedCreation, String>
    where
        F: Fn(BindingRef) -> StoredSessionConfiguration + std::marker::Send + 'static,
    {
        let is_room = purpose.is_room();
        let expected_binding = match &purpose {
            Purpose::Dossier {
                workspace: Some((_, stamp)),
                ..
            } => Some(*stamp),
            _ => None,
        };
        let mut dossier_topic = None;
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
                self.prepare_bot_watch(scope, id).await?,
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
            Purpose::Dossier { opening, topic, .. } => {
                dossier_topic = Some(topic.clone());
                (
                    ReplyFormat::Dossier {
                        opening,
                        store: self.discovery.clone(),
                        topic,
                    },
                    None,
                    Vec::new(),
                    None,
                )
            }
            Purpose::Bot { guard, mutations } => (ReplyFormat::Bot, Some(guard), mutations, None),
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
        let selected = workspace.clone();
        let creation = match self
            .store
            .prepare_session_creation(
                maka_event_log::root_store::SessionCreationRequest {
                    id,
                    fingerprint: &operation.fingerprint,
                    owner_scope: &self.prefix,
                    workspace: move |project_id| {
                        let mut selected = selected.clone();
                        if let Some(project_id) = project_id {
                            selected.project_id = Some(project_id);
                        }
                        selected
                    },
                    project,
                    now: now(),
                },
                &writer,
                move |binding| {
                    if expected_binding.is_some_and(|s| {
                        s.id != binding.id
                            || s.permission_epoch != binding.permission_epoch_at_attach
                    }) {
                        return Err(StoreError::SessionCreationRejected(
                            maka_event_log::root_store::CreationRejection::StaleWorkspaceBinding,
                        ));
                    }
                    let mut configuration = configuration(binding);
                    configuration.dossier_topic = dossier_topic.clone();
                    Ok(serde_json::to_value(configuration)?)
                },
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
        // The prepared creation now holds the workspace mutation gate.
        if let Some(stamp) = expected_binding
            && (!self.project_accepts_session(workspace).await?
                || !self
                    .store
                    .workspace_binding::<Workspace>(stamp.id)
                    .await
                    .map_err(|e| e.to_string())?
                    .is_some_and(|b| b.stamp() == stamp && b.workspace == *workspace))
        {
            return Ok(PreparedCreation::Rejected(Rejection::WorkspaceUnavailable));
        }
        let planned = self
            .canonical_catalog()?
            .planned_empty(id)
            .map_err(|error| error.to_string())?;
        let room = is_room
            .then(|| {
                self.rooms()
                    .map(|rooms| rooms.create_statement(id.to_owned()))
            })
            .transpose()?;
        let source = self.data_source.clone();
        let change = writer
            .prepare_result(|accepted| {
                let extra = if mutations.is_empty() {
                    None
                } else {
                    Some(self.bot.prepare_creation_storage(mutations, &accepted)?)
                };
                Ok(Creation {
                    creation,
                    room,
                    preset,
                    extra,
                    planned,
                    source,
                    reply_format,
                    relay,
                    guard,
                    caller,
                    bot: self.bot.clone(),
                })
            })
            .map_err(|error| error.to_string())?;
        Ok(PreparedCreation::Ready(change))
    }
}

struct Creation<S, B> {
    creation: S,
    room: Option<maka_agent_state::room::CreateRoom>,
    preset: Option<presets::CreationFence>,
    extra: Option<(Option<usize>, B)>,
    planned: maka_agent_state::session_catalog::PlannedCatalog,
    source: DataSource,
    reply_format: ReplyFormat,
    relay: Option<Relay>,
    guard: Option<Arc<tokio::sync::OwnedMutexGuard<()>>>,
    caller: Option<maka_agent_state::CallerFence>,
    bot: Arc<bot::Bot>,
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
    bot: Arc<bot::Bot>,
    registration: Option<bot::Registration>,
    thread: Option<maka_agent_state::discovery::DiscoveryCommit<String>>,
}
fn creation_reply(format: &ReplyFormat, reason: Rejection) -> Result<Value, StoreError> {
    Ok(match format {
        ReplyFormat::Dossier { .. } => {
            return Err(StoreError::InvalidTransition(format!(
                "dossier thread creation rejected: {reason:?}"
            )));
        }
        ReplyFormat::Bot => serde_json::to_value(BotOpened::Rejected {
            reason: BotRejection::CreationRejected,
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
        if let ReplyFormat::Dossier { opening, .. } = &self.reply_format {
            retained.push(opening.clone());
        }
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
        let reply_format = &self.reply_format;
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
        if let Some(fence) = &self.preset
            && let Some(reason) = fence.check(connection)?
        {
            let mut rejected = reply_only(creation_reply(reply_format, reason)?);
            if let Some(relay) = &self.relay {
                relay
                    .inbox
                    .record(connection, &rejected.value.reply, Some(&relay.material))?;
                rejected.changed = true;
            }
            return Ok(rejected);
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
        if let ReplyFormat::Dossier { store, topic, .. } = reply_format
            && let Some(session_id) = store.bound_thread(connection, topic)?
        {
            return Ok(reply_only(serde_json::to_value(DossierThread {
                session_id,
            })?));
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
                    let extra = extra.execute(connection)?;
                    changed |= extra.changed;
                    notification = notification.combine(extra.notification);
                    if extra.changed {
                        notification =
                            notification.with_topic(maka_event_log::CommitTopic::BotWatches);
                    }
                    if let Some(index) = *index {
                        registration =
                            Some(bot::Registration::from_record(extra.value[index].clone())?);
                    }
                    extra_value = Some(extra.value);
                }
                let mut record = self.planned.record(creation.value.clone())?;
                record.is_room = is_room;
                let mut thread = None;
                let reply = match reply_format {
                    ReplyFormat::Dossier { store, topic, .. } => {
                        let session_id = record.metadata.id.clone();
                        let bound = store
                            .bind_thread_statement(
                                topic.clone(),
                                session_id.clone(),
                                maka_agent_facts::durable::UnixMillis(now() as i64),
                            )
                            .execute(connection)?;
                        changed |= bound.changed;
                        notification = notification.combine(bound.notification);
                        thread = Some(bound.value);
                        serde_json::to_value(DossierThread { session_id })?
                    }
                    ReplyFormat::Bot => serde_json::to_value(BotOpened::Opened {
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
                            bot: self.bot.clone(),
                            registration,
                            thread,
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
            if let Some(thread) = success.thread {
                thread.publish();
            }
            let inner = S::committed(success.inner);
            let extra = success.extra.map(B::committed);
            if let Some(registration) = success.registration {
                success.bot.observe(registration);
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
