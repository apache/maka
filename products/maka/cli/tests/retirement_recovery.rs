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

//! A legacy archive fence converges at cold startup instead of blocking mutations.

use crate::host_support as host;
use host::{Host, Sandbox};
use maka_capabilities::call::Attachments;
use maka_host_runtime::application::{host::Client, transport::Reply};
use maka_plugin_core::operation::{OperationCleanup, OperationOutcome, OperationResult, Receipt};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::time::Duration;

async fn call(client: &Client, method: &str, input: Value) -> Value {
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut call = client
            .call("agent", method.into(), input, Attachments::new())
            .await
            .unwrap();
        call.start().await.unwrap();
        let mut reply = call.receive().await.unwrap();
        if let Reply::Prepared { .. } = reply {
            reply = call
                .confirm(json!({"purpose": "retirement-recovery"}))
                .await
                .unwrap();
        }
        reply
            .cleanup()
            .expect("terminal physical reply")
            .as_ref()
            .expect("independent original call cleanup");
        match reply {
            Reply::Finished { result, .. } => result.unwrap(),
            Reply::Mutation { reply, .. } => match reply.receipt {
                Receipt::Recorded {
                    outcome:
                        OperationOutcome::Returned {
                            result: OperationResult::Success { value },
                        },
                    cleanup,
                    ..
                } => {
                    assert_eq!(cleanup, OperationCleanup::Confirmed);
                    value
                }
                other => panic!("agent.{method} did not return a recorded success: {other:?}"),
            },
            other => panic!("unexpected terminal agent.{method}: {other:?}"),
        }
    })
    .await
    .unwrap_or_else(|_| panic!("bounded agent.{method}"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archiving_retirement_converges_after_restart() {
    let sandbox = Sandbox::new().await.unwrap();
    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();
    let created = call(
        &client,
        "create",
        json!({
            "backend": null,
            "automaticTitle": false,
            "tools": [],
            "title": "Archiving recovery",
            "labels": [],
            "workspace": {"kind": "directory", "path": sandbox.workspace},
        }),
    )
    .await;
    assert_eq!(created["kind"], "created", "{created}");
    let session = created["session"]["id"].as_str().unwrap().to_owned();
    host.cleanup().await.unwrap();

    let db = sandbox.root.join(maka_event_log::root::ROOT_DATABASE);
    {
        let connection = Connection::open(&db).unwrap();
        connection
            .execute(
                "UPDATE session_control SET archived = 1 WHERE id = ?1",
                params![&session],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO session_retirements(session_id, remove_session, completed)
                 VALUES (?1, 0, 0)",
                params![&session],
            )
            .unwrap();
        // The first Host already recorded 0097; a database written before it must
        // upgrade again on the next startup.
        connection
            .execute("DELETE FROM _sqlx_migrations WHERE version = 97", [])
            .unwrap();
    }

    let mut host = Host::spawn(&sandbox).unwrap();
    let (client, _) = host.ready().await.unwrap();

    let connection = Connection::open(&db).unwrap();
    connection.busy_timeout(Duration::from_secs(5)).unwrap();
    let archived: bool = connection
        .query_row(
            "SELECT archived FROM session_control WHERE id = ?1",
            params![&session],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        archived,
        "cold startup must keep the fenced session archived"
    );
    let retired: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM session_retirements WHERE session_id = ?1)",
            params![&session],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        !retired,
        "0097 must converge the legacy archive fence before the Host is ready"
    );

    let read = call(&client, "sessionRead", json!({"sessionId": session})).await;
    assert_eq!(read["session"]["archived"], true, "{read}");
    let restored = call(
        &client,
        "changeSession",
        json!({
            "sessionId": session,
            "expectedRevision": read["session"]["revision"],
            "action": "restore",
        }),
    )
    .await;
    assert_eq!(restored["kind"], "changed", "{restored}");
    let after = call(&client, "sessionRead", json!({"sessionId": session})).await;
    assert_eq!(after["session"]["archived"], false, "{after}");
    host.cleanup().await.unwrap();
}
