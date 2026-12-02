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
use maka_agent_facts::history_snapshot::{Continuation, ContinuationRejection};
use maka_event_log::{
    root::{RootNamespaces, RootOwner},
    root_store::RootStore,
};
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn fixture() -> (tempfile::TempDir, RootStore, crate::Store) {
    let directory = tempfile::tempdir().unwrap();
    let base = directory.path().to_owned();
    let owner = tokio::task::spawn_blocking(move || {
        RootOwner::create(
            &base.join("root"),
            &RootNamespaces {
                ownership: base.join("owners"),
                control: base.join("control"),
            },
        )
    })
    .await
    .unwrap()
    .unwrap();
    let mut migrations = maka_event_log::ROOT_MIGRATIONS.to_vec();
    migrations.extend_from_slice(crate::MIGRATIONS);
    migrations.sort_by_key(|m| m.version);
    let root = RootStore::open(Arc::new(owner), &migrations).await.unwrap();
    let data = root.data_writer().unwrap();
    let state = crate::Store::new(
        data.clone(),
        crate::DriverDomain::new(data.clone()).unwrap(),
    )
    .unwrap();
    (directory, root, state)
}

#[tokio::test]
async fn checkpoint_continuation_uses_source_relationships_and_keeps_old_captures_inert() {
    let (_directory, root, state) = fixture().await;
    let data = root.data_writer().unwrap();
    let source = root
        .create_session("source", "source", &json!({}), 1)
        .await
        .unwrap();
    let record = source.get::<serde_json::Value>().await.unwrap().unwrap();
    let owner = RunOwner {
        deployment: Uuid::new_v4(),
        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
    };
    let history = state.session_history(owner.clone(), "source".into());
    let request = CaptureRequest {
        id: SnapshotId::new(),
        cut: history.capture().await.unwrap(),
    };
    let captured = history
        .capture_checkpoint_snapshot(
            request.clone(),
            source.revision_guard(&data, record.revision).unwrap(),
            Some(ContinuationCapture::Eligible(
                state
                    .quiescence_guard(owner.clone(), "source".into())
                    .unwrap(),
            )),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        captured.manifest().await.unwrap().continuation,
        Some(Continuation::OrdinaryNativeV1)
    );
    let ordinary = history
        .capture_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: history.capture().await.unwrap(),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(ordinary.manifest().await.unwrap().continuation, None);
    root.create_session("child", "child", &json!({"parentSessionId":"source"}), 1)
        .await
        .unwrap();
    let dependent = history
        .capture_checkpoint_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: history.capture().await.unwrap(),
            },
            source.revision_guard(&data, record.revision).unwrap(),
            Some(ContinuationCapture::Eligible(
                state.quiescence_guard(owner, "source".into()).unwrap(),
            )),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        dependent.manifest().await.unwrap().continuation,
        Some(Continuation::Unavailable {
            reason: ContinuationRejection::RelatedSession
        }),
        "children are absent from the history payload but present in the source authority"
    );
    let replayed = history
        .capture_checkpoint_snapshot(
            request,
            source.revision_guard(&data, record.revision).unwrap(),
            Some(ContinuationCapture::Ineligible(
                ContinuationRejection::RelatedSession,
            )),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        replayed.manifest().await.unwrap().continuation,
        Some(Continuation::OrdinaryNativeV1),
        "replaying a captured snapshot preserves its original eligibility even after a child is created"
    );
    drop(replayed);
    drop((source, state, data, history, captured, ordinary, dependent));
    root.close().await.unwrap();
}

#[derive(Clone, Copy)]
enum Dependency {
    RevisionSelf,
    RevisionChild,
    RevisionDescendant,
    StandaloneCell,
    StandaloneEvent,
}
struct SeedDependency {
    owner: String,
    case: Dependency,
}
impl maka_event_log::writeback::Statement for SeedDependency {
    type Value = ();
    type Output = ();
    fn execute(
        &self,
        c: &rusqlite::Connection,
    ) -> Result<maka_event_log::writeback::Prepared<()>, StoreError> {
        use maka_agent_facts::session::Lineage;
        use rusqlite::params;
        match self.case {
            Dependency::RevisionSelf
            | Dependency::RevisionChild
            | Dependency::RevisionDescendant => {
                let (session, parent, root) = match self.case {
                    Dependency::RevisionSelf => ("source", "parent", "ancestor"),
                    Dependency::RevisionChild => ("child", "source", "ancestor"),
                    _ => ("descendant", "child", "source"),
                };
                let lineage = Lineage::Revision {
                    root_session_id: root.into(),
                    parent_session_id: parent.into(),
                    turn_id: "turn".into(),
                    index: 1,
                    branch: None,
                };
                c.execute("INSERT INTO agent_catalog_controls(owner,session,revision,lineage) VALUES(?,?,0,?)",params![self.owner,session,serde_json::to_string(&lineage)?])?;
            }
            Dependency::StandaloneCell => {
                c.execute("INSERT INTO agent_cells(cell,session,run,pending,body) VALUES('completed-cell','source',NULL,0,'{}')",[])?;
            }
            Dependency::StandaloneEvent => {
                let content =
                    ContentBlob::json(&json!({"completed":"standalone cell"}))?.store(c)?;
                c.execute("INSERT INTO agent_standalone_cell_events(id,cell,session,at,agent_cursor,body_content_id) VALUES('event','completed-cell','source',1,0,?)",[content])?;
            }
        }
        Ok(maka_event_log::writeback::Prepared {
            value: (),
            changed: true,
            notification: maka_event_log::writeback::Notification::NONE,
        })
    }
    fn committed(_: ()) {}
    fn isolated_rejection(_: &StoreError) -> bool {
        false
    }
}
async fn excludes_dependency(case: Dependency) {
    let (_directory, root, state) = fixture().await;
    let data = root.data_writer().unwrap();
    let source = root
        .create_session("source", "source", &json!({}), 1)
        .await
        .unwrap();
    let record = source.get::<serde_json::Value>().await.unwrap().unwrap();
    let owner = RunOwner {
        deployment: Uuid::new_v4(),
        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
    };
    let history = state.session_history(owner.clone(), "source".into());

    data.write(SeedDependency {
        owner: serde_json::to_string(&owner).unwrap(),
        case,
    })
    .await
    .unwrap();
    let captured = history
        .capture_checkpoint_snapshot(
            CaptureRequest {
                id: SnapshotId::new(),
                cut: history.capture().await.unwrap(),
            },
            source.revision_guard(&data, record.revision).unwrap(),
            Some(ContinuationCapture::Eligible(
                state.quiescence_guard(owner, "source".into()).unwrap(),
            )),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        captured.manifest().await.unwrap().continuation,
        Some(Continuation::Unavailable {
            reason: match case {
                Dependency::StandaloneCell | Dependency::StandaloneEvent =>
                    ContinuationRejection::StandaloneCell,
                _ => ContinuationRejection::RelatedSession,
            }
        }),
        "a completed dependency outside the archive must prevent continuation"
    );
    drop((source, state, data, history, captured));
    root.close().await.unwrap();
}
#[tokio::test]
async fn checkpoint_continuation_rejects_revision_without_branch() {
    excludes_dependency(Dependency::RevisionSelf).await;
}
#[tokio::test]
async fn checkpoint_continuation_rejects_revision_child_without_branch() {
    excludes_dependency(Dependency::RevisionChild).await;
}
#[tokio::test]
async fn checkpoint_continuation_rejects_revision_descendant_without_branch() {
    excludes_dependency(Dependency::RevisionDescendant).await;
}
#[tokio::test]
async fn checkpoint_continuation_rejects_completed_standalone_cell() {
    excludes_dependency(Dependency::StandaloneCell).await;
}
#[tokio::test]
async fn checkpoint_continuation_rejects_standalone_cell_history() {
    excludes_dependency(Dependency::StandaloneEvent).await;
}

#[tokio::test]
async fn busy_checkpoint_capture_does_not_abort_an_independent_write() {
    use maka_event_log::{
        connection::Query,
        writeback::{Notification, Prepared, Statement},
    };
    use std::{future::Future, task::Poll};

    struct QueueInput(String);
    impl Statement for QueueInput {
        type Value = ();
        type Output = ();
        fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
            c.execute("INSERT INTO agent_queue_items(session,request,message,owner,position,lane,state,entry_json) VALUES('source','pending','pending',?1,1,'normal','pending','{}')", [&self.0])?;
            Ok(Prepared {
                value: (),
                changed: true,
                notification: Notification::NONE,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &StoreError) -> bool {
            false
        }
    }
    struct HoldWriter(
        tokio::sync::oneshot::Sender<()>,
        std::sync::mpsc::Receiver<()>,
    );
    impl Query for HoldWriter {
        type Output = ();
        fn execute(self, _: &Connection) -> Result<(), StoreError> {
            self.0.send(()).unwrap();
            self.1
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            Ok(())
        }
    }
    let (_directory, root, state) = fixture().await;
    let data = root.data_writer().unwrap();
    let source = root
        .create_session("source", "source", &json!({}), 1)
        .await
        .unwrap();
    let revision = source
        .get::<serde_json::Value>()
        .await
        .unwrap()
        .unwrap()
        .revision;
    let owner = RunOwner {
        deployment: Uuid::new_v4(),
        namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
    };
    let history = state.session_history(owner.clone(), "source".into());
    let request = CaptureRequest {
        id: SnapshotId::new(),
        cut: history.capture().await.unwrap(),
    };
    data.write(QueueInput(serde_json::to_string(&owner).unwrap()))
        .await
        .unwrap();
    let capture = capture::Capture(
        history.namespace.clone(),
        request,
        Some(source.revision_guard(&data, revision).unwrap()),
        Some(ContinuationCapture::Eligible(
            state
                .quiescence_guard(owner.clone(), "source".into())
                .unwrap(),
        )),
    );

    // Queue both independent writes while the writer is held, so they share a batch.
    {
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let barrier = data.query_barrier(HoldWriter(entered, resume));
        tokio::pin!(barrier);
        std::future::poll_fn(|cx| {
            assert!(barrier.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        started.await.unwrap();
        let rejected = data.write(capture);
        let independent = data.write(SeedDependency {
            owner: serde_json::to_string(&owner).unwrap(),
            case: Dependency::RevisionChild,
        });
        tokio::pin!(rejected, independent);
        std::future::poll_fn(|cx| {
            assert!(rejected.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        std::future::poll_fn(|cx| {
            assert!(independent.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        release.send(()).unwrap();
        barrier.await.unwrap();
        assert!(matches!(rejected.await, Err(StoreError::SessionBusy)));
        independent
            .await
            .expect("a busy Session must not abort another Session's write");
    }
    drop((source, history, data, state));
    root.close().await.unwrap();
}
