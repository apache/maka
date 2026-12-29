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

use super::{
    call,
    host::{Host, Sandbox},
};
use maka_app_client::{Client, Journal};
use maka_host_runtime::application::host::Client as HostClient;
use maka_plugin_core::operation::{OperationOutcome, OperationResult, Receipt, RecoveryRef};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

pub(super) struct Interrupted {
    attempt: Uuid,
    reference: RecoveryRef,
    before: Value,
    pub(super) path: PathBuf,
}

async fn journal_client(sandbox: &Sandbox, host: &HostClient, address: &Path) -> Client {
    Client::new(
        HostClient::connect(address, Some(host.epoch()))
            .await
            .unwrap(),
        Journal::open(&sandbox.journal).await.unwrap(),
        "receipts".into(),
    )
    .unwrap()
}

pub(super) async fn interrupt(
    sandbox: &Sandbox,
    host: &mut Host,
    first: &HostClient,
    address: &Path,
    input: &Value,
    nonce: &str,
) -> Interrupted {
    let before = call(
        first,
        "agent",
        "observe",
        json!({"sessionId":input["checkpoint"]["sessionId"]}),
        Default::default(),
    )
    .await;
    let client = journal_client(sandbox, first, address).await;
    let attempt = Uuid::new_v4();
    let mutation = client
        .mutation(
            attempt,
            "agent",
            "restoreSessionCheckpoint",
            input.clone(),
            Default::default(),
            None,
            Value::Null,
        )
        .await
        .unwrap();
    let reference = mutation.prepare().await.unwrap().reference.unwrap();
    let db = Connection::open(sandbox.root.join(maka_event_log::root::ROOT_DATABASE)).unwrap();
    // These guards live only in the fixture Root. Pin both durable writes to
    // the pre-commit state even if the Host outruns the observing process.
    db.execute_batch(&format!(
        "CREATE TRIGGER hold_binding BEFORE UPDATE OF result_json ON checkpoint_workspace_restores
         WHEN json_extract(OLD.request_json,'$.operation.operation')='{id}'
         BEGIN SELECT RAISE(ABORT,'hold restore binding'); END;
         CREATE TRIGGER hold_settlement BEFORE UPDATE OF outcome_json ON application_operations
         WHEN OLD.operation='{id}' BEGIN SELECT RAISE(ABORT,'hold restore settlement'); END;",
        id = reference.operation
    ))
    .unwrap();
    let prepared =
        async {
            loop {
                let path: Option<String> = db.query_row(
                "SELECT json_extract(prepared_json,'$.path') FROM checkpoint_workspace_restores
                 WHERE json_extract(request_json,'$.operation.operation')=?
                 AND directory_identity_json IS NOT NULL AND result_json IS NULL",
                [reference.operation.to_string()], |row| row.get(0)
            ).optional().unwrap();
                if let Some(path) = path {
                    let path = PathBuf::from(path);
                    assert_eq!(
                        std::fs::read_to_string(path.join("effects.log")).unwrap(),
                        format!("{nonce}\n")
                    );
                    return path;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
    let confirming = mutation.confirm();
    tokio::pin!(confirming);
    let path = tokio::time::timeout(Duration::from_secs(30), async {
        // A completed confirmation, including an ordinary failure, cannot
        // stand in for losing the process during this original restore.
        tokio::select! {
            biased;
            reply = &mut confirming => panic!("restore finished before SIGKILL: {reply:?}"),
            path = prepared => path,
        }
    })
    .await
    .expect("restore did not reach its durable prepared directory");
    host.sigkill().await.unwrap();
    if let Ok(reply) = confirming.await {
        assert_eq!(reply.reference, reference);
        assert!(
            !matches!(
                reply.receipt,
                Receipt::Recorded {
                    outcome: OperationOutcome::Returned { .. },
                    ..
                }
            ),
            "{reply:?}"
        );
    }
    // The successor and both read-only receipt queries run without fault injection.
    db.execute_batch("DROP TRIGGER hold_binding; DROP TRIGGER hold_settlement;")
        .unwrap();
    Interrupted {
        attempt,
        reference,
        before: before["session"].clone(),
        path,
    }
}

impl Interrupted {
    pub(super) async fn check_recovery(
        &self,
        sandbox: &Sandbox,
        host: &HostClient,
        address: &Path,
        input: &Value,
    ) {
        let recovery = journal_client(sandbox, host, address).await;
        let original = recovery.operation(self.attempt).await.unwrap();
        assert_eq!(original.reference.as_ref(), Some(&self.reference));
        let receipt = recovery.recover(self.attempt).await.unwrap();
        assert_eq!(receipt.reference, self.reference);
        assert!(
            matches!(
                receipt.receipt,
                Receipt::Recorded {
                    outcome: OperationOutcome::Unresolved,
                    ..
                }
            ),
            "{receipt:?}"
        );
        let query = json!({"reference":self.reference,"input":input});
        let read = || {
            call(
                host,
                "agent",
                "sessionCheckpointRestoreReceipt",
                query.clone(),
                Default::default(),
            )
        };
        let evidence = read().await;
        assert_eq!(evidence["operation"]["reference"], query["reference"]);
        assert_eq!(evidence["operation"]["outcome"]["kind"], "unresolved");
        assert_eq!(evidence.get("restore"), Some(&Value::Null));
        assert_eq!(read().await, evidence);
        let current = call(
            host,
            "agent",
            "observe",
            json!({"sessionId":self.before["id"]}),
            Default::default(),
        )
        .await;
        assert_eq!(current["session"]["revision"], self.before["revision"]);
        assert_eq!(current["session"]["workspace"], self.before["workspace"]);
        assert_eq!(current["session"]["activity"], "idle");
        let parent = Path::new(input["parent"].as_str().unwrap());
        let entries: Vec<_> = std::fs::read_dir(parent)
            .unwrap()
            .map(|e| e.unwrap().path().canonicalize().unwrap())
            .collect();
        assert_eq!(
            entries,
            [self.path.canonicalize().unwrap()],
            "receipt recovery created another restore directory"
        );
        recovery.close().await.unwrap();
    }
}

/// Even while r1 is still the published Head, the original restore input
/// cannot overwrite history after the successor has completed another turn.
pub(super) async fn check_stale(
    sandbox: &Sandbox,
    host: &HostClient,
    address: &Path,
    input: &Value,
) {
    assert_eq!(
        rejected_restore(sandbox, host, address, input).await,
        "agent_history_checkpoint_unavailable"
    );
}

async fn rejected_restore(
    sandbox: &Sandbox,
    host: &HostClient,
    address: &Path,
    input: &Value,
) -> String {
    let client = journal_client(sandbox, host, address).await;
    let mutation = client
        .mutation(
            Uuid::new_v4(),
            "agent",
            "restoreSessionCheckpoint",
            input.clone(),
            Default::default(),
            None,
            Value::Null,
        )
        .await
        .unwrap();
    mutation.prepare().await.unwrap();
    let reply = mutation.confirm().await.unwrap();
    let rejection = match reply.receipt {
        Receipt::Recorded {
            outcome:
                OperationOutcome::Unknown { diagnostic }
                | OperationOutcome::Returned {
                    result: OperationResult::Failure { diagnostic },
                },
            ..
        } => diagnostic,
        other => panic!("expected restore rejection: {other:?}"),
    };
    client.close().await.unwrap();
    rejection
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_restore_checks_git_consent_before_pack_reads_and_history_import() {
    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (mut client, address) = host.ready().await.unwrap();
    let settings = call(
        &client,
        "settings",
        "connections",
        json!({"kind":"start"}),
        Default::default(),
    )
    .await;
    let connection = call(&client, "settings", "create", json!({
        "expectedCatalogRevision":settings["revision"],"connection":{
            "slug":"restore","name":"Restore","provider":{"packageId":"maka.providers","entryId":"maka.providers","scope":"profile","name":"openai-compatible"},
            "configuration":{"baseUrl":"http://127.0.0.1:9/v1"},"enabled":true,"enabledModelIds":["gpt-4.1"]
        }}), Default::default()).await;
    assert_eq!(connection["kind"], "committed", "{connection}");
    let backend = json!({"kind":"model","connectionId":connection["connection"]["connectionId"],"modelId":"gpt-4.1","thinkingLevel":null});
    let created = call(
        &client,
        "agent",
        "create",
        json!({
            "title":"Git restore","automaticTitle":false,"labels":[],"tools":[],
            "workspace":{"kind":"directory","path":sandbox.workspace},
            "backend":backend
        }),
        Default::default(),
    )
    .await;
    let session = created["session"]["id"].as_str().expect("created session");
    std::fs::write(sandbox.workspace.join("proof"), "original").unwrap();
    let plain = super::publish_workspace_checkpoint(&client, session, Value::Null).await;
    let parent = tempfile::tempdir_in(&sandbox.home).unwrap();
    let mut input = json!({
        "checkpoint":{"sessionId":session,"revision":plain["revision"]},
        "parent":parent.path(),"backend":backend,"includeGit":true,
        "permissions":{"access":"workspace_write","requestPermissions":true},
        "acceptExternalWritersRisk":true
    });
    let untouched = || {
        let db = Connection::open(sandbox.root.join(maka_event_log::root::ROOT_DATABASE)).unwrap();
        let imports: i64 = db
            .query_row(
                "SELECT count(*) FROM agent_history_snapshot_imports WHERE session=?",
                [session],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(imports, 0);
        assert!(std::fs::read_dir(parent.path()).unwrap().next().is_none());
    };
    let rejection = rejected_restore(&sandbox, &client, &address, &input).await;
    untouched();
    assert_eq!(rejection, "agent_checkpoint_git_missing");
    for args in [
        &["init", "--template=", "-b", "main"][..],
        &["add", "proof"],
        &["commit", "-m", "local"],
    ] {
        let git = std::process::Command::new("git")
            .current_dir(&sandbox.workspace)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.org",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(git.status.success(), "{git:?}");
    }
    let preview = call(
        &client,
        "agent",
        "previewHistoryCheckpoint",
        json!({"sessionId":session}),
        Default::default(),
    )
    .await;
    let published = call(
        &client,
        "agent",
        "publishCheckpoint",
        json!({
            "sessionId":session, "expectedRevision":plain["revision"],
            "confirmedSubtreeDigest":preview["subtreeDigest"],
            "workspaceConsistency":"caller_confirmed_quiescent", "includeGit":true
        }),
        Default::default(),
    )
    .await;
    assert_eq!(published["state"]["kind"], "published", "{published}");
    let head = &published["state"]["head"];
    input["checkpoint"]["revision"] = head["revision"].clone();
    input.as_object_mut().unwrap().remove("includeGit");
    let objects = sandbox.root.join("history-checkpoints/objects");
    let object = |reference: &Value| objects.join(reference["digest"].as_str().unwrap());
    let read = |reference: &Value| {
        serde_json::from_slice::<Value>(&std::fs::read(object(reference)).unwrap()).unwrap()
    };
    let manifest = read(&head["manifest"]);
    let inventory = read(&manifest["workspace"]["inventory"]);
    let pack = object(&inventory["git"]["packs"][0]["pack"]);
    let held = sandbox.home.join("withheld.pack");
    for missing in [false, true] {
        if missing {
            std::fs::rename(&pack, &held).unwrap();
        }
        let rejection = rejected_restore(&sandbox, &client, &address, &input).await;
        untouched();
        assert_eq!(rejection, "agent_checkpoint_git_not_requested");
    }
    std::fs::rename(held, pack).unwrap();
    input["includeGit"] = json!(true);
    let restored = call(
        &client,
        "agent",
        "restoreSessionCheckpoint",
        input,
        Default::default(),
    )
    .await;
    let path = Path::new(restored["path"].as_str().unwrap());
    assert_eq!(std::fs::read(path.join("proof")).unwrap(), b"original");
    assert!(path.join(".git/HEAD").is_file());
    host.quit(&mut client).await.unwrap();
}
