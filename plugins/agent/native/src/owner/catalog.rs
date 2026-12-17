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

use super::send::NativeMutation;
use super::*;
use maka_agent_facts::durable::UnixMillis;
use maka_agent_state::session_catalog::{
    ControlCommand, ControlEdit, ControlStatement, SessionCatalog,
};
use maka_event_log::{
    StoreError,
    writeback::{Prepared, Statement},
};
use maka_plugin_core::operation::RecoveryRef;

impl Owner {
    pub(crate) fn canonical_catalog(&self) -> Result<SessionCatalog, String> {
        SessionCatalog::new(
            self.store
                .data_writer()
                .map_err(|error| error.to_string())?,
            self.run_owner(),
            self.prefix.clone(),
        )
        .map_err(|error| error.to_string())
    }

    pub(crate) async fn session_summary(
        &self,
        id: &str,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Result<Session, String> {
        if !self.owns(id) {
            return Err("agent_session_unavailable".into());
        }
        let record = self
            .canonical_catalog()?
            .with_cancellation(stop.clone())
            .record(id)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("agent_session_unavailable")?;
        crate::service::summary(self, record)
    }

    pub(crate) async fn mark_read_canonical(
        &self,
        input: MarkRead,
        operation: &RecoveryRef,
    ) -> Result<NativeMutation<MarkReadResult>, String> {
        if self.stop.is_cancelled() {
            return Ok(NativeMutation::Returned(MarkReadResult::Rejected {
                reason: Rejection::Closed,
            }));
        }
        if !self.owns(&input.session_id) {
            return Ok(NativeMutation::Returned(MarkReadResult::Rejected {
                reason: Rejection::SessionUnavailable,
            }));
        }
        let catalog = self.canonical_catalog()?;
        let Some(mut record) = catalog
            .record(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(NativeMutation::Returned(MarkReadResult::Rejected {
                reason: Rejection::SessionUnavailable,
            }));
        };
        let current_tail = record
            .last_message
            .as_ref()
            .map(|message| message.tail_message_id.clone());
        match input.message_id.as_deref() {
            Some(expected) => {
                if current_tail.as_deref() != Some(expected) {
                    return Ok(NativeMutation::Returned(MarkReadResult::Observed {
                        session: Box::new(crate::service::summary(self, record)?),
                    }));
                }
            }
            None => {
                if !record.read_state.has_unread || current_tail.is_none() {
                    return Ok(NativeMutation::Returned(MarkReadResult::Observed {
                        session: Box::new(crate::service::summary(self, record)?),
                    }));
                }
            }
        }
        let command = ControlCommand {
            id: self.control_id(operation, "mark_read"),
            at: UnixMillis(now().try_into().map_err(|_| "agent_clock_invalid")?),
            expected_revision: record.control_revision,
            edit: ControlEdit::MarkRead {
                message_id: input.message_id.clone(),
            },
        };
        if input.message_id.is_none() {
            let writer = self
                .store
                .data_writer()
                .map_err(|error| error.to_string())?;
            let statement = catalog.control_statement(input.session_id.clone(), command);
            let session_id = input.session_id;
            let data_source = self.data_source.clone();
            let change = writer
                .prepare_result(|_| {
                    Ok(MarkReadCurrentTailStatement {
                        catalog,
                        session_id,
                        statement,
                        data_source,
                    })
                })
                .map_err(|error| error.to_string())?;
            return Ok(NativeMutation::Computed { change });
        }
        let change = catalog.prepare(input.session_id, command);
        // The statement verifies this exact tail and control revision in the
        // transaction that commits the original Host receipt.
        record.read_state.has_unread = false;
        record.read_state.last_read_message_id = current_tail;
        record.status.late_evidence = false;
        Ok(NativeMutation::Commit {
            value: MarkReadResult::Observed {
                session: Box::new(crate::service::summary(self, record)?),
            },
            change,
        })
    }
}

struct MarkReadCurrentTailStatement {
    catalog: SessionCatalog,
    session_id: String,
    statement: ControlStatement,
    data_source: DataSource,
}

impl Statement for MarkReadCurrentTailStatement {
    type Value = MarkReadResult;
    type Output = MarkReadResult;

    fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<Self::Value>, StoreError> {
        let committed = self.statement.execute(c)?;
        let record = self
            .catalog
            .record_in_tx(c, &self.session_id)?
            .ok_or(StoreError::SessionNotFound)?;
        let session = crate::service::summary_for(&self.data_source, record)
            .map_err(StoreError::InvalidTransition)?;
        Ok(Prepared {
            value: MarkReadResult::Observed {
                session: Box::new(session),
            },
            changed: committed.changed,
            notification: committed.notification,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        ControlStatement::isolated_rejection(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maka_agent_facts::{
        durable::{
            BackendSpec, Budget, Fact, FactId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION,
            Terminal, Trigger,
        },
        execution::{CollaborationMode, ModelBinding},
        input::{DeliveredMessage, MessageInput, RunInput},
        language::Language,
        message::{MessageDisposition, Placement, RootSourceMessage},
    };
    use maka_agent_state::{Admission, Change, ContentBlob, DriverDomain, Head, Store};
    use maka_event_log::{
        RootStore,
        root::{RootNamespaces, RootOwner},
    };
    use serde_json::json;
    use std::sync::Arc;
    use uuid::Uuid;

    #[tokio::test]
    async fn mark_read_current_tail_receipt_matches_advanced_durable_tail() {
        let temp = tempfile::tempdir().unwrap();
        let root_owner = RootOwner::create(
            &temp.path().join("root"),
            &RootNamespaces {
                ownership: temp.path().join("owners"),
                control: temp.path().join("control"),
            },
        )
        .unwrap();
        let migrations: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &migrations)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data.clone()).unwrap()).unwrap();
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        let catalog = SessionCatalog::new(data.clone(), owner.clone(), "s_".into()).unwrap();

        let creation = root
            .prepare_session_creation(
                maka_event_log::root_store::SessionCreationRequest {
                    id: "s_stream",
                    fingerprint: "fp-s_stream",
                    owner_scope: "test/agent",
                    workspace: |_| json!({"path": "/tmp"}),
                    project: None,
                    now: 1_000,
                },
                &data,
                |b| {
                    Ok(json!({
                        "title": "Streaming",
                        "titleIsManual": true,
                        "labels": [],
                        "pinned": false,
                        "workspace": b,
                        "permissions": WorkspacePermissions {
                            access: WorkspaceAccess::WorkspaceWrite,
                            request_permissions: false,
                        },
                        "boundary_revision": 1
                    }))
                },
            )
            .await
            .unwrap();
        data.write(creation).await.unwrap();

        let admit_and_finish = |text_body: &str, at: i64| {
            let store = &store;
            let owner = &owner;
            let text_body = text_body.to_owned();
            async move {
                let empty = ContentBlob::json(&json!({})).unwrap();
                let content = MessageInput::from(text_body);
                let msg = RootSourceMessage {
                    message: DeliveredMessage {
                        message_id: format!("m-{}", Uuid::new_v4()),
                        submitted_content_digest: content.content_digest().unwrap(),
                        content: content.clone(),
                        origin: None,
                    },
                    unprepared_content: content,
                    submitted_placement: Placement::CurrentTurn,
                    disposition: MessageDisposition::Steering,
                    submitted_intent: None,
                    from_channel: false,
                };
                let input = ContentBlob::json(&RunInput::Message {
                    content: msg.message.content.clone(),
                    request_fingerprint: None,
                    source_messages: vec![msg],
                })
                .unwrap();
                let spec = RunSpec {
                    schema_version: SCHEMA_VERSION,
                    session_id: "s_stream".into(),
                    owner: owner.clone(),
                    turn_id: Uuid::new_v4().to_string(),
                    origin: RunOrigin::Local,
                    trigger: Trigger::Message {
                        message_id: format!("t-{}", Uuid::new_v4()),
                    },
                    workspace: "/tmp".into(),
                    permission_basis: maka_sandbox::workspace::PermissionBasis {
                        boundary_revision: 1,
                        binding: maka_sandbox::workspace::BindingStamp {
                            id: Uuid::new_v4(),
                            permission_epoch: 1,
                        },
                    },
                    permission_ceiling: maka_sandbox::Permissions {
                        sandbox: maka_sandbox::Sandbox::Disabled,
                        approval: maka_sandbox::Approval::Never,
                    },
                    host_capabilities: Default::default(),
                    network_approval_ceiling: None,
                    filesystem_approval_ceiling: None,
                    backend: BackendSpec::Model {
                        binding: ModelBinding {
                            host_root_id: None,
                            connection_id: "conn-1".into(),
                            connection_slug: "fixture".into(),
                            model: "fixture".into(),
                        },
                        descriptor: empty.reference().clone(),
                    },
                    collaboration: CollaborationMode::Agent,
                    language: Language::EN,
                    tool_discovery: false,
                    allowed_tools: None,
                    mcp_revision: None,
                    compaction_prompt: None,
                    memory_projection: None,
                    memory_admission: Default::default(),
                    automatic_memory_epoch: None,
                    system_prompt: empty.reference().clone(),
                    tool_selection: empty.reference().clone(),
                    input: input.reference().clone(),
                    budget: Budget {
                        tokens: None,
                        retries: 1,
                        deadline: None,
                    },
                    budget_basis: None,
                };
                let run = store
                    .admit(Admission::new(spec, UnixMillis(at), vec![empty, input]))
                    .await
                    .unwrap()
                    .facts[0]
                    .run;
                let claim = store.claim(run).await.unwrap();
                let head = Head::from(&store.frontier(run).await.unwrap());
                store
                    .append(
                        &claim,
                        head,
                        vec![Change::new(
                            Fact::RunTerminated {
                                terminal: Terminal::Completed,
                                diagnostic: None,
                            },
                            UnixMillis(at + 10),
                        )],
                        vec![],
                    )
                    .await
                    .unwrap();
            }
        };

        // 1. Pre-read observes tail A (with control_revision = 0).
        admit_and_finish("first", 1_100).await;
        let pre_read = catalog.record("s_stream").await.unwrap().unwrap();
        let tail_a = pre_read
            .last_message
            .as_ref()
            .unwrap()
            .tail_message_id
            .clone();
        assert!(pre_read.read_state.has_unread);

        let command = ControlCommand {
            id: FactId::new(),
            at: UnixMillis(1_500),
            expected_revision: pre_read.control_revision,
            edit: ControlEdit::MarkRead { message_id: None },
        };
        let stmt = MarkReadCurrentTailStatement {
            catalog: catalog.clone(),
            session_id: "s_stream".into(),
            statement: catalog.control_statement("s_stream".into(), command),
            data_source: DataSource {
                state_domain: "test".into(),
                deployment: owner.deployment,
                namespace: owner.namespace.clone(),
            },
        };

        // 2. Concurrent streaming commits tail B before the markRead write transaction runs;
        // control_revision stays 0.
        admit_and_finish("second", 1_300).await;
        let advanced = catalog.record("s_stream").await.unwrap().unwrap();
        let tail_b = advanced
            .last_message
            .as_ref()
            .unwrap()
            .tail_message_id
            .clone();
        assert_ne!(tail_a, tail_b);
        assert_eq!(advanced.control_revision, pre_read.control_revision);

        // 3. Executing the computed statement commits ReadThrough(B) AND computes the Host
        // receipt from the post-commit row inside the same transaction (tail B, NOT stale A).
        let receipt = data.write(stmt).await.unwrap();
        let MarkReadResult::Observed { session } = receipt else {
            panic!("expected Observed receipt");
        };
        assert!(!session.has_unread);
        assert_eq!(session.tail_message_id.as_deref(), Some(tail_b.as_str()));
        assert_eq!(
            session.last_read_message_id.as_deref(),
            Some(tail_b.as_str())
        );

        let persisted = catalog.record("s_stream").await.unwrap().unwrap();
        assert!(!persisted.read_state.has_unread);
        assert_eq!(
            persisted.read_state.last_read_message_id.as_deref(),
            Some(tail_b.as_str())
        );
    }
}
