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

use maka_agent_facts::{
    diagnostics::{DiagnosticDetail, ExecutionFailureReason},
    durable::{
        BackendSpec, Budget, ContentRef, Fact, RunId, RunOrigin, RunOwner, RunSpec, SCHEMA_VERSION,
        Terminal, Trigger, UnixMillis,
    },
    execution::{CollaborationMode, ModelBinding},
    input::{DeliveredMessage, MessageInput, RunInput},
    language::Language,
    message::{MessageDisposition, Placement, RootSourceMessage},
};
use maka_agent_state::{Admission, Change, ContentBlob, DriverClaim, DriverDomain, Head, Store};
use maka_event_log::{
    RootStore, StoreError,
    connection::Query,
    root::{RootNamespaces, RootOwner},
    writeback::{Notification, Prepared, Statement},
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

struct Fixture {
    _temp: tempfile::TempDir,
    root: Arc<RootStore>,
    store: Store,
    owner: RunOwner,
    empty: ContentBlob,
}

impl Fixture {
    async fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let root_owner = RootOwner::create(
            &base.join("root"),
            &RootNamespaces {
                ownership: base.join("owners"),
                control: base.join("control"),
            },
        )
        .unwrap();
        let catalog: Vec<_> = maka_event_log::ROOT_MIGRATIONS
            .iter()
            .chain(maka_agent_state::MIGRATIONS)
            .copied()
            .collect();
        let root = Arc::new(
            RootStore::open(Arc::new(root_owner), &catalog)
                .await
                .unwrap(),
        );
        let data = root.data_writer().unwrap();
        let store = Store::new(data.clone(), DriverDomain::new(data).unwrap()).unwrap();
        let owner: RunOwner = serde_json::from_value(
            json!({"deployment": Uuid::new_v4(), "namespace": [Uuid::new_v4()]}),
        )
        .unwrap();
        Self {
            _temp: temp,
            root,
            store,
            owner,
            empty: ContentBlob::json(&json!({})).unwrap(),
        }
    }

    fn spec(&self, session: &str, input: ContentRef) -> RunSpec {
        let blob = self.empty.reference().clone();
        RunSpec {
            schema_version: SCHEMA_VERSION,
            session_id: session.into(),
            owner: self.owner.clone(),
            turn_id: Uuid::new_v4().to_string(),
            origin: RunOrigin::Local,
            trigger: Trigger::Message {
                message_id: format!("m-{}", Uuid::new_v4()),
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
                descriptor: blob.clone(),
            },
            collaboration: CollaborationMode::Agent,
            language: Language::EN,
            tool_discovery: false,
            allowed_tools: None,
            mcp_revision: None,
            compaction_prompt: None,
            memory_projection: None,
            work_facts_delta: None,
            memory_admission: Default::default(),
            automatic_memory_epoch: None,
            system_prompt: blob.clone(),
            tool_selection: blob,
            input,
            budget: Budget {
                tokens: None,
                retries: 2,
                deadline: None,
            },
            budget_basis: None,
        }
    }

    async fn admit_at(&self, session: &str, at_ms: i64) -> (RunId, Head, DriverClaim) {
        let input_text = MessageInput::from(format!("hello-{session}-{at_ms}"));
        let msg = RootSourceMessage {
            message: DeliveredMessage {
                message_id: format!("m-{}", Uuid::new_v4()),
                submitted_content_digest: input_text.content_digest().unwrap(),
                content: input_text.clone(),
                origin: None,
            },
            unprepared_content: input_text,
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
        let spec = self.spec(session, input.reference().clone());
        let run = RunId::new();
        let head = self
            .store
            .admit(Admission::with_identity(
                run,
                spec,
                UnixMillis(at_ms),
                vec![input, self.empty.clone()],
            ))
            .await
            .unwrap()
            .head;
        let claim = self.store.claim(run).await.unwrap();
        (run, head, claim)
    }

    async fn terminate(
        &self,
        claim: &DriverClaim,
        head: Head,
        terminal: Terminal,
        at_ms: i64,
    ) -> Head {
        self.store
            .append(
                claim,
                head,
                vec![Change::new(
                    Fact::RunTerminated {
                        terminal,
                        diagnostic: None,
                    },
                    UnixMillis(at_ms),
                )],
                vec![],
            )
            .await
            .unwrap()
            .head
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CoverageRow {
    rowid: i64,
    revision: i64,
    sequence: i64,
}

struct ReadCoverage(RunId);
impl Query for ReadCoverage {
    type Output = Option<CoverageRow>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        Ok(c.query_row(
            "SELECT rowid, revision, sequence FROM agent_diagnostic_coverage WHERE run = ?",
            [self.0.to_string()],
            |row| {
                Ok(CoverageRow {
                    rowid: row.get(0)?,
                    revision: row.get(1)?,
                    sequence: row.get(2)?,
                })
            },
        )
        .optional()?)
    }
}

struct ReadDiagnosticRowIds(RunId);
impl Query for ReadDiagnosticRowIds {
    type Output = Vec<i64>;
    fn execute(self, c: &Connection) -> Result<Self::Output, StoreError> {
        let mut stmt =
            c.prepare("SELECT rowid FROM agent_diagnostics WHERE run = ? ORDER BY sequence")?;
        let rows = stmt
            .query_map([self.0.to_string()], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

struct ExecSql(String);
impl Statement for ExecSql {
    type Value = ();
    type Output = ();
    fn execute(&self, c: &Connection) -> Result<Prepared<()>, StoreError> {
        c.execute_batch(&self.0)?;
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

#[tokio::test]
async fn cold_start_warm_skip_and_incremental_single_run_catch_up() {
    let fx = Fixture::open().await;
    let data = fx.root.data_writer().unwrap();

    let (run1, head1, claim1) = fx.admit_at("sess-a", 1_700_000_000_000).await;
    let head1 = fx
        .terminate(&claim1, head1, Terminal::Failed, 1_700_000_000_100)
        .await;
    assert_eq!(head1.revision, 2);

    let (run2, head2, claim2) = fx.admit_at("sess-b", 1_700_000_000_200).await;
    let head2 = fx
        .terminate(&claim2, head2, Terminal::Completed, 1_700_000_000_300)
        .await;
    assert_eq!(head2.revision, 2);

    assert_eq!(data.query(ReadCoverage(run1)).await.unwrap(), None);
    assert_eq!(data.query(ReadCoverage(run2)).await.unwrap(), None);

    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    let cov1_initial = data.query(ReadCoverage(run1)).await.unwrap().unwrap();
    let cov2_initial = data.query(ReadCoverage(run2)).await.unwrap().unwrap();
    assert_eq!(cov1_initial.revision, 2);
    assert_eq!(cov2_initial.revision, 2);
    let diag1_rowids = data.query(ReadDiagnosticRowIds(run1)).await.unwrap();
    assert_eq!(diag1_rowids.len(), 1);

    let diag_a = fx
        .store
        .diagnostics(fx.owner.clone(), "sess-a".into())
        .unwrap();
    let page = diag_a.page(None, None, 16, 64 * 1024).await.unwrap();
    assert_eq!(page.entries.len(), 1);
    assert!(matches!(
        page.entries[0].detail,
        DiagnosticDetail::Execution {
            reason: ExecutionFailureReason::ExecutionFailed,
            ..
        }
    ));

    let mut changes = data.subscribe_changes().unwrap();
    let _ = changes.borrow_and_update();
    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    assert!(
        !changes.has_changed().unwrap(),
        "clean ensure_diagnostics must not commit a write transaction"
    );
    assert_eq!(
        data.query(ReadCoverage(run1)).await.unwrap(),
        Some(cov1_initial)
    );
    assert_eq!(
        data.query(ReadCoverage(run2)).await.unwrap(),
        Some(cov2_initial)
    );
    assert_eq!(
        data.query(ReadDiagnosticRowIds(run1)).await.unwrap(),
        diag1_rowids
    );

    let (run3, head3, claim3) = fx.admit_at("sess-a", 1_700_000_000_400).await;
    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    let cov3_rev1 = data.query(ReadCoverage(run3)).await.unwrap().unwrap();
    assert_eq!(cov3_rev1.revision, 1);
    let cov1_before_advance = data.query(ReadCoverage(run1)).await.unwrap().unwrap();
    let cov2_before_advance = data.query(ReadCoverage(run2)).await.unwrap().unwrap();

    let head3 = fx
        .terminate(&claim3, head3, Terminal::Cancelled, 1_700_000_000_500)
        .await;
    assert_eq!(head3.revision, 2);

    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    let cov3_rev2 = data.query(ReadCoverage(run3)).await.unwrap().unwrap();
    assert_eq!(cov3_rev2.revision, 2);
    assert!(cov3_rev2.sequence > cov3_rev1.sequence);
    assert_eq!(
        data.query(ReadCoverage(run1)).await.unwrap(),
        Some(cov1_before_advance)
    );
    assert_eq!(
        data.query(ReadCoverage(run2)).await.unwrap(),
        Some(cov2_before_advance)
    );
    assert_eq!(
        data.query(ReadDiagnosticRowIds(run1)).await.unwrap(),
        diag1_rowids
    );

    let page = diag_a.page(None, None, 16, 64 * 1024).await.unwrap();
    assert_eq!(page.entries.len(), 2);
    assert!(matches!(
        page.entries[0].detail,
        DiagnosticDetail::Execution {
            reason: ExecutionFailureReason::Cancelled,
            ..
        }
    ));

    let cov3_before_run4 = data.query(ReadCoverage(run3)).await.unwrap().unwrap();
    let (run4, head4, claim4) = fx.admit_at("sess-a", 1_700_000_000_600).await;
    let _ = fx
        .terminate(&claim4, head4, Terminal::Failed, 1_700_000_000_700)
        .await;
    assert_eq!(data.query(ReadCoverage(run4)).await.unwrap(), None);

    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    let cov4 = data.query(ReadCoverage(run4)).await.unwrap().unwrap();
    assert_eq!(cov4.revision, 2);
    assert_eq!(
        data.query(ReadCoverage(run3)).await.unwrap(),
        Some(cov3_before_run4)
    );
    assert_eq!(
        data.query(ReadDiagnosticRowIds(run1)).await.unwrap(),
        diag1_rowids
    );
    let page = diag_a.page(None, None, 16, 64 * 1024).await.unwrap();
    assert_eq!(page.entries.len(), 3);

    fx.root.drain().await;
}

#[tokio::test]
async fn recovers_missing_or_stale_headers_and_fails_closed_on_corrupt_coverage() {
    let fx = Fixture::open().await;
    let data = fx.root.data_writer().unwrap();

    let (run_missing_hdr, head1, claim1) = fx.admit_at("sess-missing-hdr", 1_700_000_001_000).await;
    let _ = fx
        .terminate(&claim1, head1, Terminal::Failed, 1_700_000_001_100)
        .await;
    data.write(ExecSql(format!(
        "DELETE FROM agent_runs WHERE run = '{run_missing_hdr}';"
    )))
    .await
    .unwrap();

    let (run_stale_hdr, head2, claim2) = fx.admit_at("sess-stale-hdr", 1_700_000_001_200).await;
    let _ = fx
        .terminate(&claim2, head2, Terminal::Cancelled, 1_700_000_001_300)
        .await;
    data.write(ExecSql(format!(
        "UPDATE agent_runs SET schema_version = 1 WHERE run = '{run_stale_hdr}';"
    )))
    .await
    .unwrap();

    fx.store.ensure_diagnostics(fx.owner.clone()).await.unwrap();
    assert_eq!(
        data.query(ReadCoverage(run_missing_hdr))
            .await
            .unwrap()
            .unwrap()
            .revision,
        2
    );
    assert_eq!(
        data.query(ReadCoverage(run_stale_hdr))
            .await
            .unwrap()
            .unwrap()
            .revision,
        2
    );

    let (run_corrupt, head3, claim3) = fx.admit_at("sess-corrupt", 1_700_000_001_400).await;
    let _ = fx
        .terminate(&claim3, head3, Terminal::Completed, 1_700_000_001_500)
        .await;
    let (run_uncovered, _, _) = fx.admit_at("sess-uncovered", 1_700_000_001_600).await;

    let foreign_seq = data
        .query(ReadCoverage(run_missing_hdr))
        .await
        .unwrap()
        .unwrap()
        .sequence;
    data.write(ExecSql(format!(
        "INSERT INTO agent_diagnostic_coverage(run, revision, sequence) VALUES('{run_corrupt}', 1, {foreign_seq});"
    )))
    .await
    .unwrap();

    let err = fx
        .store
        .ensure_diagnostics(fx.owner.clone())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("valid canonical prefix"),
        "unexpected error: {err}"
    );
    assert_eq!(
        data.query(ReadCoverage(run_uncovered)).await.unwrap(),
        None,
        "corrupt candidate must fail before mutating other sessions"
    );

    fx.root.drain().await;
}

#[tokio::test]
async fn fails_closed_when_run_header_revision_is_non_positive_or_lags_facts_tail() {
    for (label, corrupt_revision) in [("non_positive", 0i64), ("lagging", 1i64)] {
        let fx = Fixture::open().await;
        let data = fx.root.data_writer().unwrap();

        let (run_bad_hdr, head1, claim1) = fx
            .admit_at(&format!("sess-bad-hdr-{label}"), 1_700_000_002_000)
            .await;
        let _ = fx
            .terminate(&claim1, head1, Terminal::Failed, 1_700_000_002_100)
            .await;
        let (run_uncovered, _, _) = fx
            .admit_at(&format!("sess-sibling-{label}"), 1_700_000_002_200)
            .await;

        data.write(ExecSql(format!(
            "UPDATE agent_runs SET revision = {corrupt_revision} WHERE run = '{run_bad_hdr}';"
        )))
        .await
        .unwrap();

        let err = fx
            .store
            .ensure_diagnostics(fx.owner.clone())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("invalid canonical run header"),
            "{label}: unexpected error: {err}"
        );
        assert_eq!(
            data.query(ReadCoverage(run_uncovered)).await.unwrap(),
            None,
            "{label}: corrupt header must fail before mutating other sessions"
        );

        fx.root.drain().await;
    }
}
